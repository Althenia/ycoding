import { expect, test } from "bun:test"
import { emptySwarm, reduceSwarm, seedSwarmBoard, swarmNodes } from "../src/context/coordination"
import { swarmRows } from "../src/feature-plugins/sidebar/subagents"

test("a Project Board snapshot supplies the hierarchy and states missing from the live event stream", () => {
  const state = reduceSwarm(emptySwarm, {
    id: "evt_project",
    type: "coordination.group.created",
    data: { groupID: "cgrp_project", name: "Project", masterSessionID: "ses_master", memberSessionIDs: ["ses_member"] },
  })
  const board = {
    groupID: "cgrp_project",
    nodes: [
      { sessionID: "ses_master", role: "master", title: "Master", state: "idle" },
      { sessionID: "ses_supervisor", parentSessionID: "ses_master", role: "supervisor", title: "Supervisor", state: "supervising" },
      { sessionID: "ses_member", parentSessionID: "ses_supervisor", role: "member", title: "Member", state: "running" },
      { sessionID: "ses_child", parentSessionID: "ses_member", role: "subagent", title: "Child", state: "failed" },
    ],
    tasks: [], handoffs: [], reviews: [],
  } as const
  const rows = swarmRows(swarmNodes(seedSwarmBoard(state, board), "ses_master")!)
  expect(rows.map((row) => [row.sessionID, row.role, row.state, row.depth])).toEqual([
    ["ses_master", "master", "idle", 0],
    ["ses_supervisor", "supervisor", "supervising", 1],
    ["ses_member", "member", "running", 2],
    ["ses_child", "subagent", "failed", 3],
  ])
})

test("a pushed state before the board snapshot retains its state and receives missing hierarchy metadata", () => {
  let state = reduceSwarm(emptySwarm, {
    id: "evt_project", type: "coordination.group.created",
    data: { groupID: "cgrp_project", name: "Project", masterSessionID: "ses_master", memberSessionIDs: ["ses_member"] },
  })
  state = reduceSwarm(state, { id: "evt_child", type: "session.execution.started", data: { sessionID: "ses_child" } })
  const board = {
    groupID: "cgrp_project",
    nodes: [
      { sessionID: "ses_master", role: "master", title: "Master", state: "idle" },
      { sessionID: "ses_member", parentSessionID: "ses_master", role: "member", title: "Member", state: "idle" },
      { sessionID: "ses_child", parentSessionID: "ses_member", role: "subagent", title: "Child", state: "idle" },
    ],
  } as const
  expect(swarmRows(swarmNodes(seedSwarmBoard(state, board), "ses_master")!).map((row) => [row.title, row.state, row.depth])).toEqual([
    ["Master", "idle", 0], ["Member", "idle", 1], ["Child", "running", 2],
  ])
})

test("a session creation event does not hide the state reported by the board snapshot", () => {
  const state = [
    { id: "evt_project", type: "coordination.group.created", data: { groupID: "cgrp_project", name: "Project", masterSessionID: "ses_master", memberSessionIDs: ["ses_member"] } },
    { id: "evt_created", type: "session.created", data: { sessionID: "ses_member", title: "Member" } },
  ].reduce(reduceSwarm, emptySwarm)
  const board = { groupID: "cgrp_project", nodes: [
    { sessionID: "ses_master", role: "master", title: "Master", state: "idle" },
    { sessionID: "ses_member", parentSessionID: "ses_master", role: "member", title: "Member", state: "running" },
  ] } as const
  const seeded = seedSwarmBoard(state, board)
  expect(swarmRows(swarmNodes(seeded, "ses_master")!).map((row) => [row.title, row.state])).toEqual([
    ["Master", "idle"], ["Member", "running"],
  ])
  const completed = reduceSwarm(seeded, { id: "evt_done", type: "session.execution.succeeded", data: { sessionID: "ses_member" } })
  expect(swarmNodes(completed, "ses_master")!.find((node) => node.sessionID === "ses_member")?.state).toBe("idle")
})

test("a settled request clears an older board waiting state", () => {
  const state = reduceSwarm(emptySwarm, {
    id: "evt_project", type: "coordination.group.created",
    data: { groupID: "cgrp_project", name: "Project", masterSessionID: "ses_master", memberSessionIDs: ["ses_member"] },
  })
  const board = { groupID: "cgrp_project", nodes: [
    { sessionID: "ses_master", role: "master", title: "Master", state: "idle" },
    { sessionID: "ses_member", parentSessionID: "ses_master", role: "member", title: "Member", state: "waiting" },
  ] } as const
  const asked = reduceSwarm(seedSwarmBoard(state, board), { id: "evt_ask", type: "permission.asked", data: { sessionID: "ses_member", id: "per_one", action: "edit", resources: [] } })
  const settled = reduceSwarm(asked, { id: "evt_reply", type: "permission.replied", data: { sessionID: "ses_member", requestID: "per_one" } })
  expect(swarmNodes(settled, "ses_master")!.find((node) => node.sessionID === "ses_member")?.state).toBe("idle")
})
