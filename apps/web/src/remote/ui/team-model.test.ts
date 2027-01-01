import { expect, test } from "bun:test"
import { accountedTask } from "../../../test/usage-fixture"
import { createTeamShellReader, type TeamShellOutput, appendTeamShellOutput, canAnswerSubagent, canCancelSubagent, canContinueRecovery, isDeferredQuestion, taskStateLabel, teamShellCommand, shellOwnerLabel, teamActiveCount, teamActivityLabel, runningExecution, formatCacheHit, formatElapsed, isManagedSubagent, pinAction, shellRows, siblingTargets, taskRows, usageSlots, TEAM_SHELL_OUTPUT_TAIL_LIMIT, blockedSubagentMembers, liveSwarmState, swarmColumn, swarmCounts, swarmIndex, swarmStatusRow, swarmSummary, teamSwarmMembers, type SwarmMember, type TeamSubagent } from "./team-model"

const task = (id: string, state: TeamSubagent["state"], updatedAt: number): TeamSubagent => ({
  sessionID: id, parentID: "ses_root", agent: "omoikane", description: `Review ${id}`, state, revision: 1,
  updatedAt, startedAt: 1_000, modelLabel: "openai/gpt-6-sol#high",
})

test("running execution separates live tasks and shells from waiting and completed history", () => {
  const runningTask: TeamSubagent = task("ses_live", "running", 1)
  const shell = { id: "sh_live", ownerID: "ses_root", command: "fixture", status: "running" as const, startedAt: 1 }
  const data = { status: "ready" as const, shellStatus: "ready" as const, tasks: [runningTask, task("ses_wait", "waiting", 2), task("ses_done", "completed", 3)], shells: [shell, { ...shell, id: "sh_done", status: "exited" as const }] }
  expect(runningExecution(data)).toEqual({ tasks: [runningTask], shells: [shell], taskNotice: undefined, shellNotice: undefined })
  expect(runningExecution({ ...data, tasks: [task("ses_live", "cancelled", 4)], shells: [{ ...shell, status: "killed" }] })).toEqual({ tasks: [], shells: [], taskNotice: undefined, shellNotice: undefined })
  expect(runningExecution({ ...data, status: "loading", shellStatus: "error", next: "more", shellTruncated: true })).toMatchObject({ taskNotice: "Subagents are loading.", shellNotice: "Running shells are unavailable." })
  expect(runningExecution({ ...data, next: "more", shellTruncated: true })).toMatchObject({ taskNotice: "More subagents may be available.", shellNotice: "More shells may be available." })
  expect(runningExecution({ ...data, shellTruncated: true, shellRunningTruncated: false }).shellNotice).toBeUndefined()
  expect(runningExecution({ ...data, shellTruncated: true, shellRunningTruncated: true }).shellNotice).toBe("More shells may be available.")
  for (const state of ["starting", "waiting", "supervising", "cancelling", "completed", "cancelled", "failed", "lost"] as const) {
    expect(runningExecution({ ...data, tasks: [task("ses_live", state, 4)] }).tasks).toEqual([])
  }
  for (const status of ["exited", "timeout", "memory-limit", "killed"] as const) {
    expect(runningExecution({ ...data, shells: [{ ...shell, status }] }).shells).toEqual([])
  }
  expect(runningExecution({ ...data, status: "loading", shellStatus: "loading" }).tasks).toEqual([runningTask])
  expect(runningExecution({ ...data, status: "loading", shellStatus: "loading" }).shells).toEqual([shell])
  expect(runningExecution({ ...data, tasks: [], shells: [] })).toEqual({ tasks: [], shells: [], taskNotice: undefined, shellNotice: undefined })
})

test("only managed child Sessions hide the composer; BTW and roots keep it", () => {
  expect(isManagedSubagent({ parentID: "ses_root", agent: "omoikane" })).toBe(true)
  expect(isManagedSubagent({ parentID: "ses_root", agent: undefined })).toBe(true)
  expect(isManagedSubagent({ parentID: "ses_root", agent: "btw" })).toBe(false)
  expect(isManagedSubagent({ agent: "omoikane" })).toBe(false)
})

test("a paused child stays active without contributing to running, waiting or finished totals", () => {
  const paused = task("ses_paused", "paused", 3_000)
  const live = task("ses_live", "running", 4_000)
  const data = { status: "ready", shellStatus: "ready", rootID: "ses_root", shells: [], tasks: [live, paused] } as const
  expect(taskStateLabel(paused)).toBe("paused")
  expect(taskRows(data.tasks)).toEqual(["section:active", "ses_paused", "ses_live"])
  expect(teamActiveCount(data)).toBe(2)
  expect(runningExecution(data).tasks).toEqual([live])
  expect(canAnswerSubagent(paused)).toBe(false)
  const members = teamSwarmMembers(data)
  expect(members.map(member => member.state)).toEqual([undefined, "running", "paused"])
  expect(swarmColumn(paused.state)).toBe("active")
  const counts = swarmCounts(members)
  expect(counts).toMatchObject({ running: 1, waiting: 0, finished: 0 })
  expect(swarmStatusRow(counts).active).toBe(2)
})

test("a supervising owner stays unfinished with a literal state label and a cancel action", () => {
  const owner = task("ses_owner", "supervising", 3_000)
  expect(taskStateLabel(owner)).toBe("supervising")
  expect(canCancelSubagent(owner.state)).toBe(true)
  expect(taskRows([owner, task("ses_done", "completed", 2_000)])).toEqual(["section:active", "ses_owner", "section:inactive", "ses_done"])
})

test("task sections keep stable ID rows across fresh objects and active-to-inactive transitions", () => {
  const first = [task("ses_a", "running", 3_000), task("ses_b", "waiting", 4_000), task("ses_c", "completed", 2_000)]
  expect(taskRows(first)).toEqual(["section:active", "ses_b", "ses_a", "section:inactive", "ses_c"])
  expect(taskRows(first.map((entry) => ({ ...entry })))).toEqual(taskRows(first))
  expect(taskRows(first.map((entry) => entry.sessionID === "ses_a" ? { ...entry, state: "cancelled" } : entry))).toEqual([
    "section:active", "ses_b", "section:inactive", "ses_c", "ses_a",
  ])
  expect(canCancelSubagent("starting")).toBe(true)
  expect(canCancelSubagent("running")).toBe(true)
  expect(canCancelSubagent("waiting")).toBe(true)
  expect(canCancelSubagent("cancelling")).toBe(false)
  expect(canCancelSubagent("completed")).toBe(false)
})

test("subagent navigation and diagnostics use reported values without inventing quota", () => {
  const tasks = [task("ses_a", "running", 3_000), task("ses_b", "waiting", 4_000), task("ses_c", "completed", 2_000)]
  expect(siblingTargets(tasks, "ses_b")).toEqual({ previous: undefined, next: "ses_a" })
  expect(siblingTargets(tasks, "ses_a")).toEqual({ previous: "ses_b", next: "ses_c" })
  expect(formatCacheHit(undefined)).toBe("—")
  expect(formatCacheHit(1)).toBe("100% hit")
  expect(formatElapsed(1_000, 37_021_000)).toBe("10h 17m")
})

test("shell groups keep owner and shell IDs stable across fresh rows", () => {
  const shells = [
    { id: "sh_1", ownerID: "ses_root", command: "bun test", status: "running" as const, startedAt: 1 },
    { id: "sh_2", ownerID: "ses_child", command: "git status", status: "running" as const, startedAt: 2 },
    { id: "sh_3", ownerID: "ses_root", command: "bun lint", status: "running" as const, startedAt: 3 },
  ]
  expect(shellRows(shells)).toEqual(["owner:ses_root", "sh_1", "sh_3", "owner:ses_child", "sh_2"])
  expect(shellRows(shells.map((entry) => ({ ...entry })))).toEqual(shellRows(shells))
})

test("the Team count is the reported active total, else the active tasks in the loaded page", () => {
  const tasks = [task("ses_a", "running", 3_000), task("ses_b", "completed", 2_000), task("ses_c", "waiting", 1_000)]
  const data = { status: "ready" as const, shellStatus: "ready" as const, shells: [], tasks }
  expect(teamActiveCount({ ...data, activeTotal: 7 })).toBe(7)
  expect(teamActiveCount(data)).toBe(2)
  expect(teamActiveCount({ ...data, tasks: [] })).toBe(0)
})

test("Team activity includes only live shells, distinguishes unreported and truncated counts, and retains counts on background refresh", () => {
  const data = { status: "ready" as const, activeTotal: 0, tasks: [], shellStatus: "ready" as const, shells: [{ id: "sh_1", ownerID: "ses_root", command: "fixture", status: "running" as const, startedAt: 1 }] }
  expect(teamActiveCount(data)).toBe(1)
  expect(teamActivityLabel(data)).toBe("1 active")
  expect(teamActivityLabel({ ...data, shellTruncated: true })).toBe("At least 1 active")
  expect(teamActivityLabel({ ...data, activeTotal: 7, next: "more" })).toBe("At least 8 active")
  expect(teamActivityLabel({ ...data, shells: [], shellTruncated: true })).toBe("Activity counts not received")
  expect(teamActivityLabel({ ...data, shellStatus: "loading", shells: [] })).toBe("Activity counts not received")
  expect(teamActivityLabel({ ...data, activeTotal: undefined, next: "next" })).toBe("At least 1 active")
  expect(teamActiveCount({ ...data, shellStatus: "loading", shells: [] })).toBeUndefined()
  expect(teamActiveCount({ ...data, shellStatus: "error" })).toBeUndefined()
  for (const status of ["exited", "timeout", "memory-limit", "killed"] as const) expect(teamActiveCount({ ...data, shells: [{ ...data.shells[0]!, status }] })).toBe(0)
})

test("progress on a running task never reshuffles its section, while a state change still moves it", () => {
  const launched = (id: string, startedAt: number, updatedAt: number, state: TeamSubagent["state"] = "running"): TeamSubagent => ({ ...task(id, state, updatedAt), startedAt })
  const before = [launched("ses_a", 1_000, 3_000), launched("ses_b", 2_000, 2_500), launched("ses_c", 3_000, 2_000)]
  expect(taskRows(before)).toEqual(["section:active", "ses_c", "ses_b", "ses_a"])
  const progressed = [launched("ses_a", 1_000, 9_000), launched("ses_b", 2_000, 2_500), launched("ses_c", 3_000, 2_000)]
  expect(taskRows(progressed)).toEqual(taskRows(before))
  expect(taskRows([launched("ses_a", 1_000, 9_000, "waiting"), launched("ses_b", 2_000, 2_500), launched("ses_c", 3_000, 2_000)])).toEqual(["section:active", "ses_a", "ses_c", "ses_b"])
})

test("finished tasks list the most recently finished first and keep that order", () => {
  const finished = [task("ses_a", "completed", 2_000), task("ses_b", "failed", 4_000), task("ses_c", "completed", 3_000)]
  expect(taskRows(finished)).toEqual(["section:inactive", "ses_c", "ses_a", "ses_b"])
})

test("pinned tasks lead Team under Pinned in pin-time order, followed by existing task sections", () => {
  const tasks = [
    { ...task("ses_recent_pin", "completed", 9_000), pinnedAt: 20 },
    task("ses_running", "running", 8_000),
    { ...task("ses_early_pin", "running", 1_000), pinnedAt: 10 },
    task("ses_done", "completed", 7_000),
  ]
  expect(taskRows(tasks)).toEqual(["section:pinned", "ses_early_pin", "ses_recent_pin", "section:active", "ses_running", "section:inactive", "ses_done"])
})

test("Team pin controls name the action from durable pin state", () => {
  expect(pinAction(task("ses_child", "running", 1_000))).toEqual({ pinned: false, action: "pin", label: "Pin Review ses_child", title: "Pin" })
  expect(pinAction({ ...task("ses_child", "running", 1_000), pinnedAt: 4_000 })).toEqual({ pinned: true, action: "unpin", label: "Unpin Review ses_child", title: "Unpin" })
})

test("usage always yields the same four slots and leaves absent accounting unreported", () => {
  const base = task("ses_a", "running", 3_000)
  const keys = (slots: ReturnType<typeof usageSlots>) => slots.map((slot) => slot.key)
  expect(keys(usageSlots(base, {}))).toEqual(["tokens", "cost", "context", "cache"])
  expect(usageSlots(base, {}).map((slot) => [slot.state, slot.value])).toEqual([["unreported", "Tokens not received"], ["unreported", "Cost not received"], ["unreported", "Context not received"], ["unreported", "Cache not received"]])
  expect(usageSlots(base, { loading: true }).map((slot) => slot.state)).toEqual(["loading", "loading", "loading", "loading"])
  const reported = { ...base, accounting: accountedTask(base.sessionID), contextTotal: 800, contextLimit: 2_000, cacheHitRatio: 0.75 }
  expect(usageSlots(reported, { loading: true }).map((slot) => [slot.state, slot.value])).toEqual([["value", "20"], ["value", "$0.25"], ["value", "800 / 2,000"], ["value", "75% hit"]])
  expect(usageSlots(reported, {})[2]?.meter).toBeCloseTo(0.4)
  const noLimit = usageSlots({ ...reported, contextLimit: undefined }, {})[2]
  expect(noLimit?.value).toBe("800 / no limit received")
  expect(noLimit?.meter).toBeUndefined()
  expect(usageSlots({ ...reported, accounting: accountedTask(base.sessionID, 0, 0) }, {}).slice(0, 2).map((slot) => slot.value)).toEqual(["0", "$0.00"])
  const partial = accountedTask(base.sessionID)
  expect(usageSlots({ ...reported, accounting: { ...partial, status: "so-far", attribution: "partial", total: { ...partial.total, cost: { known: 0.25, pricedRequests: 1, unpricedRequests: 1, provenance: "recorded" } } } }, {})[1]?.value).toBe("at least $0.25 recorded · so far")
  expect(usageSlots({ ...reported, contextTotal: 5_000, contextLimit: 2_000 }, {})[2]?.meter).toBe(1)
  const unpriced = { ...partial, total: { ...partial.total, cost: { pricedRequests: 0, unpricedRequests: 1 } } }
  expect(usageSlots({ ...reported, accounting: unpriced }, {})[1]).toMatchObject({ state: "value", value: "No price for this request" })
  expect(usageSlots({ ...reported, accounting: { ...unpriced, status: "so-far" } }, {})[1]?.value).toBe("No price for this request · so far")
  expect(usageSlots({ ...reported, accounting: undefined }, {})[1]).toMatchObject({ state: "unreported", value: "Cost not received" })
})

test("shell owners are labelled from family evidence, including a completed child missing from the loaded task page", () => {
  const shells = [
    { id: "sh_root", ownerID: "ses_root", command: "bun test", status: "running" as const, startedAt: 1 },
    { id: "sh_done", ownerID: "ses_done", ownerAgent: "reviewer", ownerTitle: "Finished review", command: "bun run typecheck", status: "running" as const, startedAt: 2 },
    { id: "sh_task", ownerID: "ses_a", ownerAgent: "stale", ownerTitle: "Stale title", command: "git status", status: "running" as const, startedAt: 3 },
    { id: "sh_chat", ownerID: "ses_btw", command: "ls", status: "running" as const, startedAt: 4 },
  ]
  const labels = shells.map((shell) => shellOwnerLabel(shell, {
    rootID: "ses_root",
    tasks: [task("ses_a", "completed", 3_000)],
    sideChats: [{ id: "ses_btw", title: "Quick question", updatedAt: 5 }],
  }))
  expect(labels).toEqual(["Main session", "reviewer · Finished review", "omoikane · Review ses_a", "Side chat · Quick question"])
  expect(labels).not.toContain("Unknown session")
})

test("team shell output appends pages and keeps only the bounded tail", () => {
  expect(appendTeamShellOutput("", "line 1\nline 2\n")).toBe("line 1\nline 2\n")
  expect(appendTeamShellOutput("line 1\n", "line 2\n")).toBe("line 1\nline 2\n")
  const huge = appendTeamShellOutput("line 1\n", "y".repeat(TEAM_SHELL_OUTPUT_TAIL_LIMIT + 5_000))
  expect(huge.length).toBeLessThanOrEqual(TEAM_SHELL_OUTPUT_TAIL_LIMIT)
  expect(huge.endsWith("y".repeat(100))).toBe(true)
  expect(huge).not.toContain("line 1")
  expect(appendTeamShellOutput("", `${"a".repeat(25)}\nkept line kept line\n`, 30)).toBe("kept line kept line\n")
})

test("a shell keeps its list preview while the opened view uses the complete command", () => {
  const command = `cat <<'EOF'\n${"long command line\n".repeat(500)}EOF`
  const shell = { command: `${command.slice(0, 255)}…` }
  expect(teamShellCommand(shell)).toBe(shell.command)
  expect(teamShellCommand(shell, { command })).toBe(command)
  expect(teamShellCommand(shell, { command: "" })).toBe("")
  expect(shell.command).toHaveLength(256)
  expect(shell.command.endsWith("…")).toBe(true)
})

test("a connector without task costs states the update in Tokens and Cost, never a bare dash", () => {
  const base: TeamSubagent = { sessionID: "ses_child", parentID: "ses_root", description: "Task", state: "running", revision: 1, updatedAt: 1, cacheHitRatio: 0.5 }
  const slots = usageSlots(base, { accountingUnsupported: true })
  expect(slots.map((slot) => [slot.label, slot.state, slot.value])).toEqual([
    ["Tokens (inclusive)", "unsupported", "Update YCoding"], ["Cost (inclusive)", "unsupported", "Update YCoding"], ["Context", "unreported", "Context not received"], ["Step cache", "value", "50% hit"],
  ])
  expect(usageSlots(base, { accountingUnsupported: true, loading: true }).map((slot) => slot.state)).toEqual(["unsupported", "unsupported", "loading", "value"])
  expect(usageSlots(base, { loading: true }).slice(0, 2).map((slot) => slot.state)).toEqual(["loading", "loading"])
  expect(usageSlots({ ...base, accounting: accountedTask("ses_child") }, { accountingUnsupported: true }).slice(0, 2).map((slot) => slot.state)).toEqual(["value", "value"])
})

test("a stopped recovery reads as stopped and can be continued by a human, while a deferred question waits in Review instead of the Team form", () => {
  const stopped = { ...task("ses_a", "cancelled", 2_000), stoppedRecovery: { itemID: "rvw_stopped" } }
  expect(taskStateLabel(stopped)).toBe("stopped")
  expect(taskStateLabel(task("ses_a", "cancelled", 2_000))).toBe("cancelled")
  expect(canContinueRecovery(stopped)).toBe(true)
  expect(canContinueRecovery(task("ses_a", "cancelled", 2_000))).toBe(false)
  const waiting = { ...task("ses_b", "waiting", 3_000), question: { id: "qst_1", text: "Which?" } }
  expect(canAnswerSubagent(waiting)).toBe(true)
  expect(canAnswerSubagent({ ...waiting, question: { ...waiting.question, deferred: true } })).toBe(false)
  expect(canAnswerSubagent({ ...waiting, state: "running" })).toBe(false)
  expect(canAnswerSubagent(task("ses_c", "waiting", 4_000))).toBe(false)
  expect(isDeferredQuestion({ ...waiting, question: { ...waiting.question, deferred: true } })).toBe(true)
  expect(isDeferredQuestion(waiting)).toBe(false)
  const recoveryText = "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box."
  expect(isDeferredQuestion({ ...waiting, stoppedRecovery: { itemID: "rvw_rec" } })).toBe(true)
  expect(canAnswerSubagent({ ...waiting, stoppedRecovery: { itemID: "rvw_rec" } })).toBe(false)
  expect(isDeferredQuestion({ ...waiting, question: { id: "qst_rec", text: recoveryText } })).toBe(true)
  expect(canAnswerSubagent({ ...waiting, question: { id: "qst_rec", text: recoveryText } })).toBe(false)
})

const swarm: readonly SwarmMember[] = [
  { id: "ses_master", role: "master", title: "Main", state: "running" },
  { id: "ses_member_a", parentID: "ses_master", role: "member", title: "Builder", state: "running" },
  { id: "ses_member_b", role: "member", title: "Reviewer", state: "waiting" },
  { id: "ses_member_c", parentID: "ses_master", role: "member", title: "Archivist", state: "idle" },
  { id: "ses_sub_a", parentID: "ses_member_a", role: "subagent", title: "Tester", state: "running" },
  { id: "ses_sub_b", parentID: "ses_member_a", role: "subagent", title: "Linter", state: "failed" },
  { id: "ses_sub_c", parentID: "ses_member_b", role: "subagent", title: "Docs", state: "completed" },
]

test("the swarm index nests Master, member and subagent by recorded parent and attaches an unowned member to the Master", () => {
  const index = swarmIndex(swarm)
  expect(index.roots).toEqual(["ses_master"])
  expect(index.children.get("ses_master")).toEqual(["ses_member_a", "ses_member_b", "ses_member_c"])
  expect(index.children.get("ses_member_a")).toEqual(["ses_sub_a", "ses_sub_b"])
  expect(index.children.get("ses_member_b")).toEqual(["ses_sub_c"])
})

test("the swarm index keeps unknown parents as roots and breaks parent cycles without dropping sessions", () => {
  const roots = swarmIndex([{ id: "ses_lost", parentID: "ses_missing", role: "subagent", title: "Lost parent" }]).roots
  expect(roots).toEqual(["ses_lost"])
  const cyclic = swarmIndex([{ id: "ses_a", parentID: "ses_b", role: "subagent", title: "A" }, { id: "ses_b", parentID: "ses_a", role: "subagent", title: "B" }])
  expect([...cyclic.byID.keys()].sort()).toEqual(["ses_a", "ses_b"])
  expect(cyclic.roots.length).toBe(1)
})

test("concurrent running, waiting, idle and failed sessions are counted together across the hierarchy", () => {
  const counts = swarmCounts(swarmIndex(swarm).byID.values())
  expect(counts).toEqual({ running: 3, waiting: 1, idle: 1, failed: 1, blocked: 0, finished: 1 })
  expect(swarmSummary(counts)).toBe("3 running · 1 waiting · 1 idle · 1 failed · 1 finished")
  expect(swarmCounts([{ id: "a", role: "subagent", title: "A", state: "starting" }, { id: "b", role: "subagent", title: "B", state: "lost" }, { id: "c", role: "master", title: "C" }]))
    .toEqual({ running: 1, waiting: 0, idle: 0, failed: 1, blocked: 0, finished: 0 })
})

test("pushed session status moves Master and member states and leaves task-reported subagent states alone", () => {
  const status = { running: new Set(["ses_member_c"]), attention: new Set(["ses_master"]), failed: new Set(["ses_member_a"]), lost: new Set<string>() }
  const states = swarm.map((member) => [member.id, liveSwarmState(member, status).state])
  expect(states).toEqual([["ses_master", "waiting"], ["ses_member_a", "failed"], ["ses_member_b", "idle"], ["ses_member_c", "running"], ["ses_sub_a", "running"], ["ses_sub_b", "failed"], ["ses_sub_c", "completed"]])
  expect(liveSwarmState(swarm[0]!, undefined)).toBe(swarm[0]!)
})

test("a blocked or unavailable subagent keeps its reason, never counts as running and replaces a same-ID running entry", () => {
  const blocked = [{ id: "ses_sub_a", parentID: "ses_member_a", title: "Tester", agent: "tester", reason: "Model is unavailable for this Project" }]
  expect(blockedSubagentMembers(blocked)).toEqual([{ id: "ses_sub_a", parentID: "ses_member_a", role: "subagent", title: "Tester", agent: "tester", state: "blocked", reason: "Model is unavailable for this Project" }])
  const index = swarmIndex(swarm, blocked)
  expect(index.byID.get("ses_sub_a")).toMatchObject({ state: "blocked", reason: "Model is unavailable for this Project" })
  expect(index.children.get("ses_member_a")).toEqual(["ses_sub_a", "ses_sub_b"])
  const counts = swarmCounts(index.byID.values())
  expect(counts.running).toBe(2)
  expect(counts.blocked).toBe(1)
})

test("Team tasks form a Master hierarchy with supervising children as supervisors", () => {
  const members = teamSwarmMembers({ rootID: "ses_root", tasks: [task("ses_a", "running", 2), task("ses_lead", "supervising", 3)] })
  expect(members.map((member) => [member.id, member.role, member.state])).toEqual([["ses_root", "master", undefined], ["ses_a", "subagent", "running"], ["ses_lead", "supervisor", "supervising"]])
  expect(swarmIndex(members).children.get("ses_root")).toEqual(["ses_a", "ses_lead"])
})

test("a selected shell consumes each cursor once, keeps output on error and drains one final page", async () => {
  const shell = { id: "sh_live", ownerID: "ses_job", command: "test", status: "running" as const, startedAt: 1, pid: 42 }
  const replies = [
    { text: "one\n", cursor: 4, size: 4, command: "test full", truncated: false },
    { text: "one\n", cursor: 4, size: 4, truncated: false },
    new Error("Connection lost"),
    { text: "two\n", cursor: 8, size: 8, status: "exited", truncated: false },
  ]
  const calls: unknown[] = []
  const reader = createTeamShellReader(async (owner, id, cursor) => {
    calls.push([owner, id, cursor])
    const next = replies.shift()
    if (!next || next instanceof Error) throw next ?? new Error("unexpected call")
    return next
  })
  await reader.open(shell)
  await reader.refresh(shell)
  await reader.refresh(shell)
  expect(reader.state()?.page).toMatchObject({ text: "one\n", command: "test full" })
  expect(reader.state()?.error).toBe("Connection lost")
  await reader.refresh(undefined)
  expect(calls).toHaveLength(3)
  await reader.retry(undefined)
  await reader.refresh(undefined)
  expect(reader.state()?.page).toMatchObject({ text: "one\ntwo\n", status: "exited" })
  expect(calls).toEqual([0, 4, 4, 4].map(cursor => ["ses_job", "sh_live", cursor]))
})

test("returning to a reused shell ID rejects an old response and a changed owner even at the same PID", async () => {
  const shell = { id: "sh_live", ownerID: "ses_job", command: "test", status: "running" as const, startedAt: 1, pid: 42 }
  const later = { ...shell, startedAt: 2 }
  const first = Promise.withResolvers<TeamShellOutput>()
  const requests: string[] = []
  const reader = createTeamShellReader(async (owner, id) => {
    requests.push(`${owner}:${id}`)
    return requests.length === 1 ? first.promise : { text: "new", cursor: 3, size: 3, truncated: false }
  })
  const pending = reader.open(shell)
  await reader.refresh(shell)
  await reader.open(later)
  first.resolve({ text: "old", cursor: 3, size: 3, truncated: false })
  await pending
  expect(reader.state()?.page?.text).toBe("new")
  await reader.refresh({ ...later, ownerID: "ses_other" })
  expect(requests).toEqual(["ses_job:sh_live", "ses_job:sh_live"])
  expect(reader.state()?.error).toContain("changed")
})

test("a live process dropped from inventory gets one terminal read and a stalled cursor cannot spin", async () => {
  const shell = { id: "sh_live", ownerID: "ses_job", command: "test", status: "running" as const, startedAt: 1 }
  const cursors: number[] = []
  const reader = createTeamShellReader(async (_owner, _id, cursor) => {
    cursors.push(cursor)
    return { text: "x", cursor: 1, size: cursors.length > 2 ? 8 : 1, truncated: false }
  })
  await reader.open(shell)
  await reader.refresh(undefined)
  await reader.refresh(undefined)
  expect(cursors).toEqual([0, 1])
  await reader.open(shell)
  await reader.refresh(shell)
  await reader.refresh(shell)
  expect(cursors).toEqual([0, 1, 0, 1])
  expect(reader.state()?.error).toContain("advance")
})

test("terminal pages drain to the final cursor once and report only lines evicted from scrollback", async () => {
  const process = { id: "sh_1", ownerID: "ses_a", command: "test", status: "running" as const, startedAt: 10 }
  const initial = "first\nsecond\n" + "x".repeat(TEAM_SHELL_OUTPUT_TAIL_LIMIT - 13)
  const cursors: number[] = []
  const reader = createTeamShellReader(async (_owner, _shell, cursor) => {
    cursors.push(cursor)
    if (!cursor) return { text: initial, cursor: initial.length, size: initial.length + 6, status: "exited", truncated: false }
    return { text: "final\n", cursor: initial.length + 6, size: initial.length + 6, truncated: false }
  })
  await reader.open(process)
  await reader.refresh(process)
  await reader.refresh(process)
  expect(cursors).toEqual([0, initial.length])
  expect(reader.state()?.page?.text).toBe(initial.slice(13) + "final\n")
  expect(reader.state()?.page?.status).toBe("exited")
  expect(reader.state()?.page?.truncated).toBe(true)
  expect(reader.state()?.evictedLines).toBe(2)
})

test("shell output rejects a shrinking stream and retries from the last verified byte", async () => {
  const shell = { id: "sh_test", ownerID: "ses_owner", command: "test", status: "running" as const, startedAt: 1, pid: 42 }
  const calls: number[] = []
  const reader = createTeamShellReader(async (_owner, _id, cursor) => {
    calls.push(cursor)
    if (calls.length === 1) return { text: "first", cursor: 5, size: 9, truncated: false }
    if (calls.length === 2) return { text: "x", cursor: 6, size: 6, truncated: false }
    return { text: "last", cursor: 9, size: 9, truncated: false, status: "exited" }
  })
  await reader.open(shell)
  await reader.refresh(shell)
  expect(reader.state()?.page?.text).toBe("first")
  expect(reader.state()?.error).toContain("Retry output")
  await reader.refresh(shell)
  await reader.retry(shell)
  expect(calls).toEqual([0, 5, 5])
  expect(reader.state()?.page?.text).toBe("firstlast")
})
