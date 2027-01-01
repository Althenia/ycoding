import { describe, expect, test } from "bun:test"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteStore, readSessionInfo } from "../src/remote/store"
import { officeInputFromRemote } from "../src/remote/office/adapter"
import { projectOffice } from "../src/remote/office/model"
import { defaultOfficePreferences } from "../src/remote/office/preferences"
import { createRemoteTransport, type RemoteTransportHandlers } from "../src/remote/transport"
import { noResend } from "./transport-fence"
import { pacedFlowTimeoutMs, startRelayDouble, waitFor, type RelayHandlerOutcome, type RelayHandlerResult } from "./relay-double"
import { createRemoteStoreClock } from "./remote-store-clock"
import { createRemoteQueries } from "../src/remote/queries"
import { footerStatus } from "../src/remote/ui/status-footer-model"
import type { RelayRequestView } from "../src/remote/wire-views"

const task = (sessionID: string, parentID = "ses_a", state = "running") => ({
  sessionID, parentID, description: `Task ${sessionID}`, agent: "builder",
  model: { providerID: "openai", id: "gpt-5" }, background: true, state,
  revision: 1, time: { created: 1, updated: 2 },
})

async function setup(handler: (operation: string, sessionID?: string, cursor?: unknown) => RelayHandlerResult,
  snapshot?: (sessionID: string) => unknown, other?: (request: RelayRequestView) => RelayHandlerResult, clock?: ReturnType<typeof createRemoteStoreClock>) {
  const relay = await startRelayDouble({ handler: (request) => request.operation === "session.subagent.list"
    ? handler(request.operation, request.sessionID, request.input?.cursor) : other?.(request) ?? "default", snapshot })
  const sent: string[] = []
  const transportHandlers: RemoteTransportHandlers[] = []
  const store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, handlers) => {
      transportHandlers.push(handlers)
      const transport = createRemoteTransport({ ...noResend, url: relay.wsURL(deviceID), handlers, resetDelayMs: 10 })
      return { ...transport, request: (operation, request) => { sent.push(operation); return transport.request(operation, request) } }
    },
    batchMs: 1,
    ...(clock === undefined ? {} : { schedule: clock.schedule, monotonicNow: clock.now }),
  })
  await store.load()
  await waitFor(() => store.state().sessions.length > 0, 5_000)
  return { store, relay, sent, transportHandlers, stop: async () => { store.dispose(); await relay.stop() } }
}

describe("remote team facts", () => {
  test("a mixed paused page and v2 task notices keep the selected Team connected and read-only", async () => {
    const page = (state: string, revision: number) => ({
      data: [{ ...task("ses_child", "ses_a", state), revision, run: 1, runStartedAt: 1 }, task("ses_sibling")],
      summary: { total: 2, active: 2, running: state === "paused" ? 1 : 2, waiting: 0, paused: state === "paused" ? 1 : 0, failed: 0 }, cursor: {},
    })
    const replies = [page("running", 1), page("paused", 2), page("running", 3)]
    const h = await setup(() => ({ ok: true, value: replies.shift() }), undefined,
      request => request.operation === "session.subagent.message" ? { ok: true, value: { data: task("ses_child") } } : "default")
    const notice = { kind: "INDEX_NOTICE_TASK", parent_id: "ses_a", session_id: "ses_child", event_type: "session.task.updated.2" }
    const rows = () => h.store.state().team?.tasks.map(row => [row.sessionID, row.state, row.revision])
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.status === "ready")
      const generation = h.store.state().generation
      const handlers = h.transportHandlers.at(-1)!
      expect(rows()).toEqual([["ses_child", "running", 1], ["ses_sibling", "running", 1]])
      handlers.onIndexNotices?.([{ ...notice, detail: "paused" }])
      await waitFor(() => replies.length === 1 && !h.store.state().team?.refreshing)
      expect(h.store.state().team).toMatchObject({ rootID: "ses_a", status: "ready", total: 2, activeTotal: 2 })
      expect(rows()).toEqual([["ses_child", "paused", 2], ["ses_sibling", "running", 1]])
      expect(officeInputFromRemote(h.store.state()).team?.members.map(row => row.state)).toEqual(["paused", "running"])
      expect((await h.store.messageSubagent("ses_child", "Steer")).status).toBe("failed")
      expect((await h.store.resumeSubagent("ses_child")).status).toBe("failed")
      expect((await h.store.removeSubagent("ses_child")).status).toBe("failed")
      expect((await h.store.answerSubagent("ses_child", "qst_stale", "Proceed")).status).toBe("failed")
      handlers.onIndexNotices?.([{ ...notice, detail: "unpaused" }])
      await waitFor(() => replies.length === 0 && !h.store.state().team?.refreshing)
      expect(rows()).toEqual([["ses_child", "running", 3], ["ses_sibling", "running", 1]])
      expect(h.store.state()).toMatchObject({ generation, activeSessionID: "ses_a", transport: { kind: "open" }, teamCues: [] })
      expect(h.relay.requests.filter(row => row.operation.startsWith("session.subagent.")).map(row => [row.operation, row.sessionID]))
        .toEqual(Array.from({ length: 3 }, () => ["session.subagent.list", "ses_a"]))
      expect(h.sent).not.toContain("session.archive")
    } finally { await h.stop() }
  })

  test("Restart on a cancelled subagent sends it one restart message, however often it is clicked", async () => {
    const h = await setup(() => ({ ok: true, value: { data: [task("ses_child", "ses_a", "cancelled")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      request => request.operation === "session.subagent.message" ? { ok: true, value: { data: task("ses_child", "ses_a", "running") } } : "default")
    try {
      h.store.watchTeam(true); await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.status === "ready")
      const results = await Promise.all([h.store.resumeSubagent("ses_child"), h.store.resumeSubagent("ses_child")])
      expect(results.map(result => result.status)).toEqual(["ok", "failed"])
      const messages = h.relay.requests.filter(request => request.operation === "session.subagent.message")
      expect(messages).toHaveLength(1)
      expect(messages[0]?.input).toMatchObject({ childID: "ses_child", text: "Restart the task.", delivery: "steer" })
      expect(h.sent).not.toContain("session.subagent.resume")
    } finally { await h.stop() }
  })

  test("Restart sent again after a lost reply or a reload repeats the same message", async () => {
    const sent: unknown[] = []
    const run = async () => {
      const h = await setup(() => ({ ok: true, value: { data: [task("ses_child", "ses_a", "cancelled")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
        request => {
          if (request.operation !== "session.subagent.message") return "default"
          sent.push(request.input)
          return { ok: true, value: { data: task("ses_child", "ses_other", "running") } }
        })
      try {
        h.store.watchTeam(true); await h.store.selectSession("ses_a")
        await waitFor(() => h.store.state().team?.status === "ready")
        expect((await h.store.resumeSubagent("ses_child")).status).toBe("unknown")
        expect((await h.store.resumeSubagent("ses_child")).status).toBe("unknown")
      } finally { await h.stop() }
    }
    await run()
    await run()
    expect(sent).toHaveLength(4)
    expect(new Set(sent.map(input => JSON.stringify(input))).size).toBe(1)
  })

  test("Atelier parity: the selected family's footer shows seven active, not one loaded", async () => {
    const h = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 14, active: 7, running: 7, waiting: 0 }, cursor: { next: "more" } } }), undefined,
      request => request.operation === "session.team.shell.list" ? { ok: true, value: { data: [
        { id: "sh_one", ownerID: "ses_a", command: "bun test", status: "running", startedAt: 1 },
        { id: "sh_two", ownerID: "ses_a", command: "bun check", status: "exited", startedAt: 2 },
      ], truncated: true } } : "default")
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.status === "ready" && h.store.state().team?.shellStatus === "ready")
      const state = h.store.state()
      expect(state.team).toMatchObject({ total: 14, activeTotal: 7, next: "more", shellTruncated: true })
      expect(state.team?.tasks).toHaveLength(1)
      expect(footerStatus(state.view, state.team).tail.filter(item => item.key !== "defer").map(item => item.text)).toEqual(["subagents 7", "shells 1+"])
    } finally { await h.stop() }
  })

  test("fifty running commands stay an exact count while older finished ones are left out", async () => {
    const h = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }), undefined,
      request => request.operation === "session.team.shell.list" ? { ok: true, value: {
        data: Array.from({ length: 50 }, (_, index) => ({ id: `sh_${index}`, ownerID: "ses_a", command: "sleep 60", status: "running", startedAt: index + 1 })),
        truncated: true,
        running_truncated: false,
      } } : "default")
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.status === "ready" && h.store.state().team?.shellStatus === "ready")
      const state = h.store.state()
      expect(state.team).toMatchObject({ shellTruncated: true, shellRunningTruncated: false })
      expect(footerStatus(state.view, state.team).tail.filter(item => item.key !== "defer").map(item => item.text)).toEqual(["subagents 1", "shells 50"])
    } finally { await h.stop() }
  })

  test("discovering a grandchild never installs it in the root's controlled Team or sends a root-owned mutation", async () => {
    const h = await setup((_operation, ownerID) => ({ ok: true, value: { data: ownerID === "ses_child" ? [{ ...task("ses_grandchild", "ses_child", "waiting"), question: { id: "qst_nested", text: "Proceed?", time: 2 } }] : [task("ses_child")], summary: { total: 1, active: 1, running: ownerID === "ses_child" ? 0 : 1, waiting: ownerID === "ses_child" ? 1 : 0 }, cursor: {} } }))
    try {
      h.store.watchTeam(true); await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.status === "ready")
      const state = h.store.state()
      const queries = createRemoteQueries(h.store.link, h.store.queryClient)
      const page = await h.store.queryClient.fetchQuery(queries.childTeam({ deviceID: state.activeDeviceID!, generation: state.generation }, true, "ses_a", "ses_child"))
      expect(page.tasks.map(task => task.sessionID)).toEqual(["ses_grandchild"])
      expect(h.store.state().team?.rootID).toBe("ses_a")
      expect(h.store.state().team?.tasks.map(task => task.sessionID)).toEqual(["ses_child"])
      expect(await h.store.cancelSubagent("ses_grandchild")).toMatchObject({ status: "failed" })
      expect(await h.store.answerSubagent("ses_grandchild", "qst_nested", "Proceed")).toMatchObject({ status: "failed" })
      expect(await h.store.pinSubagent("ses_grandchild", true)).toMatchObject({ status: "failed" })
      expect(h.relay.requests.filter(request => ["session.subagent.cancel", "session.subagent.answer", "session.subagent.pin"].includes(request.operation))).toEqual([])
      expect(h.relay.requests.some(request => request.operation === "session.subagent.list" && request.sessionID === "ses_child" && request.input === undefined)).toBe(true)
    } finally { await h.stop() }
  })
  test("unsupported shell states are excluded and cannot be killed", async () => {
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined, (request) => {
      if (request.operation === "session.team.shell.list") return { ok: true, value: { data: [
        { id: "sh_running", ownerID: "ses_a", command: "bun test", status: "running", startedAt: 1 },
        { id: "sh_unsupported", ownerID: "ses_a", command: "bun check", status: "queued", startedAt: 2 },
      ] } }
      return "default"
    })
    try {
      h.store.watchTeam(true); await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shellStatus === "ready")
      expect(h.store.state().team?.shells.map((shell) => shell.id)).toEqual(["sh_running"])
      expect(await h.store.killTeamShell("sh_unsupported")).toMatchObject({ status: "failed" })
      expect(h.relay.requests.filter((request) => request.operation === "session.team.shell.control")).toHaveLength(0)
    } finally { await h.stop() }
  })

  test("family shell invalidations share one pending read and a single trailing refresh", async () => {
    const gate = Promise.withResolvers<RelayHandlerOutcome>()
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined, (request) => {
      if (request.operation !== "session.team.shell.list") return "default"
      expect(request.sessionID).toBe("ses_a")
      return reads() === 1 ? gate.promise : { ok: true, value: { data: [
        { id: "sh_latest", ownerID: "ses_a", command: "fixture", status: "running", startedAt: 2 },
      ] } }
    })
    const reads = () => h.sent.filter((operation) => operation === "session.team.shell.list").length
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.relay.requests.some((request) => request.operation === "session.team.shell.list"))
      h.relay.pushStatus(["ses_a"], [])
      h.relay.pushStatus([], [])
      h.relay.pushStatus(["ses_barrier"], [])
      await waitFor(() => h.store.state().sessionStatus?.running.has("ses_barrier") === true)
      expect(reads()).toBe(1)
      gate.resolve({ ok: true, value: { data: [] } })
      await waitFor(() => h.store.state().team?.shells[0]?.id === "sh_latest")
      expect(reads()).toBe(2)
    } finally { gate.resolve("default"); await h.stop() }
  })

  for (const operation of ["session.team.shell.list", "session.family.activity"] as const) {
    test(`${operation} publishes each completed read under continuous invalidation`, async () => {
      const gates = Array.from({ length: 4 }, () => Promise.withResolvers<RelayHandlerOutcome>())
      const office = operation === "session.family.activity"
      const clock = createRemoteStoreClock()
      const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
        (request) => request.operation === operation ? gates[reads() - 1]!.promise : "default", clock)
      const reads = () => h.sent.filter((name) => name === operation).length
      const observed = () => office ? h.store.state().familyActivity?.members[0]?.activity?.text : h.store.state().team?.shells[0]?.id
      try {
        h.store.watchTeam(true)
        if (office) h.store.watchFamilyActivity(true)
        await h.store.selectSession("ses_a")
        for (const [index, gate] of gates.entries()) {
          await waitFor(() => h.relay.requests.filter((request) => request.operation === operation).length === index + 1)
          const request = h.relay.requests.findLast((entry) => entry.operation === operation)!
          expect(request.sessionID).toBe("ses_a")
          expect(request.input).toEqual(office ? { sessionIDs: [] } : { additions: true })
          if (index > 0) expect(observed()).toBe(`sh_sample_${index - 1}`)
          const last = index === gates.length - 1
          if (!last) {
            h.relay.pushStatus(["ses_a"], [])
            h.relay.pushStatus([], [])
            h.relay.pushStatus([`ses_barrier_${index}`], [])
            await waitFor(() => h.store.state().sessionStatus?.running.has(`ses_barrier_${index}`) === true)
            expect(reads()).toBe(index + 1)
          }
          const sample = `sh_sample_${index}`
          gate.resolve({ ok: true, value: { data: office
            ? [{ sessionID: "ses_a", executing: !last, ...(!last ? { activity: { kind: "tool", room: "qa", text: sample } } : {}) }]
            : last ? [] : [{ id: sample, ownerID: "ses_a", command: "fixture", status: "running", startedAt: index + 1 }] } })
        }
        await waitFor(() => office ? h.store.state().familyActivity?.members[0]?.executing === false : h.store.state().team?.shells.length === 0)
        await clock.advanceBy(60_000)
        expect(reads()).toBe(gates.length)
        if (!office) expect(h.sent).not.toContain("session.family.activity")
      } finally {
        gates.forEach((gate) => gate.resolve("default"))
        await h.stop()
      }
    })
  }

  test("Team refresh retries a failed shell list without starting Office polling", async () => {
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => request.operation !== "session.team.shell.list" ? "default" : h.sent.filter((name) => name === request.operation).length === 1
        ? { ok: false, code: "internal_error", message: "Shell list unavailable" }
        : { ok: true, value: { data: [{ id: "sh_retry", ownerID: "ses_a", command: "fixture", status: "running", startedAt: 1 }] } })
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shellStatus === "error")
      await h.store.loadTeamControls()
      expect(h.store.state().team).toMatchObject({ shellStatus: "ready", shells: [{ id: "sh_retry" }] })
      expect(h.sent).not.toContain("session.family.activity")
    } finally { await h.stop() }
  })

  test("an open Office follows direct child admissions on inventory invalidation without a parent tool event", async () => {
    const children: ReturnType<typeof task>[] = []
    const h = await setup((_operation, root, cursor) => {
      expect(root).toBe("ses_a")
      expect(cursor).toBeUndefined()
      return { ok: true, value: { data: children, summary: { total: children.length, active: children.length, running: children.length, waiting: 0 }, cursor: {} } }
    }, undefined, request => {
      if (request.operation !== "session.family.activity") return "default"
      expect(request.sessionID).toBe("ses_a")
      expect(request.input?.sessionIDs).toEqual(children.map(child => child.sessionID))
      return { ok: true, value: { data: [{ sessionID: "ses_a", executing: false }, ...children.map(child => ({ sessionID: child.sessionID, executing: true }))] } }
    })
    try {
      h.store.watchTeam(true)
      h.store.watchFamilyActivity(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().familyActivity?.status === "ready" && h.store.state().team?.shellStatus === "ready")
      const actors = () => projectOffice(officeInputFromRemote(h.store.state()), defaultOfficePreferences).actors.map(actor => actor.sessionID).sort()
      expect(actors()).toEqual(["ses_a"])
      const shellReads = () => h.sent.filter(operation => operation === "session.team.shell.list").length
      const initial = shellReads()
      children.push(task("ses_first"), task("ses_second"))
      h.relay.pushSessions([])
      await waitFor(() => shellReads() > initial && h.store.state().team?.shellStatus === "ready" && h.store.state().familyActivity?.members.length === 3)
      expect(actors()).toEqual(["ses_a", "ses_first", "ses_second"])
      expect(h.sent.filter(operation => operation === "session.subagent.list")).toHaveLength(2)
      expect(shellReads()).toBe(initial + 1)
      expect(h.store.state().activeSessionID).toBe("ses_a")
    } finally { await h.stop() }
  })

  test("Office coalesces inventory storms and ignores delayed roster replies after a root change", async () => {
    const clock = createRemoteStoreClock()
    const late = Promise.withResolvers<RelayHandlerOutcome>()
    const reads: string[] = []
    const roster = (id: string) => ({ ok: true as const, value: { data: [task(`ses_child_${id}`, id)], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } })
    const h = await setup((_operation, root, cursor) => {
      if (!root || cursor !== undefined) throw new Error("Expected the first roster page")
      reads.push(root)
      return reads.length === 2 ? late.promise : roster(root)
    }, undefined, request => {
      if (request.operation !== "session.family.activity") return "default"
      const id = request.sessionID
      expect(request.input?.sessionIDs).toEqual([`ses_child_${id}`])
      return { ok: true, value: { data: [{ sessionID: id, executing: false }, { sessionID: `ses_child_${id}`, executing: true }] } }
    }, clock)
    try {
      h.store.watchTeam(true)
      h.store.watchFamilyActivity(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().familyActivity?.status === "ready")
      const initialShells = h.sent.filter(name => name === "session.team.shell.list").length
      for (let i = 0; i < 24; i++) h.relay.pushSessions([])
      h.relay.pushStatus(["ses_barrier"], [])
      await waitFor(() => h.store.state().sessionStatus?.running.has("ses_barrier") === true)
      await clock.advanceBy(1_500)
      expect(h.sent.filter(name => name === "session.subagent.list")).toHaveLength(2)
      await waitFor(() => reads.length === 2)
      expect(h.sent.filter(name => name === "session.team.shell.list").length).toBeGreaterThan(initialShells)
      await h.store.selectSession("ses_b")
      late.resolve(roster("ses_a"))
      await waitFor(() => h.store.state().familyActivity?.rootID === "ses_b" && h.store.state().familyActivity?.status === "ready")
      h.store.watchFamilyActivity(false)
      h.relay.pushSessions([])
      h.relay.pushStatus(["ses_settled"], [])
      await waitFor(() => h.store.state().sessionStatus?.running.has("ses_settled") === true)
      await clock.advanceBy(60_000)
      expect(reads).toEqual(["ses_a", "ses_a", "ses_b"])
      expect(h.store.state().team?.tasks.map(item => item.sessionID)).toEqual(["ses_child_ses_b"])
    } finally { late.resolve("default"); await h.stop() }
  })

  test("an inventory invalidation reconciles family shell deletions without a running-status transition", async () => {
    let live = true
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined, (request) => {
      if (request.operation === "session.team.shell.list") return { ok: true, value: { data: live ? [
        { id: "sh_external_running", ownerID: "ses_a", command: "bun test", status: "running", startedAt: 1 },
        { id: "sh_external_check", ownerID: "ses_a", command: "bun check", status: "running", startedAt: 2 },
      ] : [] } }
      return "default"
    })
    try {
      h.store.watchTeam(true); await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shells.length === 2)
      live = false
      h.relay.pushSessions([])
      await waitFor(() => h.store.state().team?.shells.length === 0)
      const reads = h.relay.requests.filter((request) => request.operation === "session.team.shell.list")
      expect(reads.length).toBeGreaterThanOrEqual(2)
      expect(reads.every((request) => request.sessionID === "ses_a" && Bun.deepEquals(request.input, { additions: true }))).toBe(true)
    } finally { await h.stop() }
  })

  test("a stopped recovery and a deferred question stay on their tasks, and a human Continue sends one review decision for the stopped item", async () => {
    let stopped = true
    const gate = Promise.withResolvers<RelayHandlerOutcome>()
    const h = await setup(() => ({ ok: true, value: { data: [
      { ...task("ses_stopped", "ses_a", "cancelled"), ...(stopped ? { stoppedRecovery: { itemID: "rvw_stopped" } } : {}) },
      { ...task("ses_waiting", "ses_a", "waiting"), question: { id: "qst_1", text: "Which?", deferred: true, time: 2 } },
      { ...task("ses_bad", "ses_a", "cancelled"), stoppedRecovery: { itemID: "grq_not_a_review" } },
    ], summary: { total: 3, active: 1, running: 1, waiting: 0 }, cursor: {} } }), undefined, (request) => {
      if (request.operation !== "session.review.decide") return "default"
      return gate.promise.then((outcome) => { if (outcome !== "default" && outcome !== "silent" && outcome !== "close" && "ok" in outcome && outcome.ok) stopped = false; return outcome })
    })
    const decisions = () => h.relay.requests.filter((request) => request.operation === "session.review.decide")
    try {
      h.store.watchTeam(true); await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.tasks.length === 3)
      const tasks = h.store.state().team!.tasks
      expect(tasks.find((item) => item.sessionID === "ses_stopped")?.stoppedRecovery).toEqual({ itemID: "rvw_stopped" })
      expect(tasks.find((item) => item.sessionID === "ses_waiting")?.question).toEqual({ id: "qst_1", text: "Which?", deferred: true, created: 2 })
      expect(tasks.find((item) => item.sessionID === "ses_bad")?.stoppedRecovery).toBeUndefined()
      for (const childID of ["ses_waiting", "ses_bad", "ses_unknown"]) expect(await h.store.continueRecovery(childID)).toMatchObject({ status: "failed" })
      expect(decisions()).toHaveLength(0)

      const first = h.store.continueRecovery("ses_stopped")
      await waitFor(() => decisions().length === 1)
      expect(await h.store.continueRecovery("ses_stopped")).toMatchObject({ status: "failed", message: expect.stringContaining("already being sent") })
      expect(decisions()).toHaveLength(1)
      gate.resolve({ ok: true, value: null })
      expect(await first).toEqual({ status: "ok", message: "" })
      expect(decisions()[0]).toMatchObject({ sessionID: "ses_stopped", input: { itemID: "rvw_stopped", decision: { kind: "recovery", choice: "continue" } } })
      expect(h.store.state().team?.tasks.find((item) => item.sessionID === "ses_stopped")?.stoppedRecovery).toBeUndefined()
      expect(await h.store.continueRecovery("ses_stopped")).toMatchObject({ status: "failed" })
      expect(decisions()).toHaveLength(1)
    } finally { await h.stop() }
  })

  test("a refused or unconfirmed Continue is reported once and never replayed on its own", async () => {
    for (const [outcome, status] of [
      [{ ok: false, code: "invalid_message", message: "The local server refused a conflicting request; do not replay it automatically" }, "failed"],
      ["close", "unknown"],
    ] as const) {
      const h = await setup(() => ({ ok: true, value: { data: [{ ...task("ses_stopped", "ses_a", "cancelled"), stoppedRecovery: { itemID: "rvw_stopped" } }], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
        (request) => request.operation === "session.review.decide" ? outcome : "default")
      try {
        h.store.watchTeam(true); await h.store.selectSession("ses_a")
        await waitFor(() => h.store.state().team?.tasks.length === 1)
        expect(await h.store.continueRecovery("ses_stopped")).toMatchObject({ status })
        await Bun.sleep(100)
        expect(h.relay.requests.filter((request) => request.operation === "session.review.decide")).toHaveLength(1)
      } finally { await h.stop() }
    }
  })

  test("an opened shell retains its verified owner for the final read after leaving the live list", async () => {
    let live = true
    const command = "bun test --watch"
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined, (request) => {
      if (request.operation === "session.team.shell.list") return { ok: true, value: { data: live ? [{ id: "sh_final", ownerID: "ses_a", command, status: "running", startedAt: 1 }] : [] } }
      if (request.operation === "shell.output") return { ok: true, value: { data: { output: live ? "first" : "final", cursor: live ? 5 : 10, size: live ? 5 : 10, truncated: false } } }
      return "default"
    })
    try {
      h.store.watchTeam(true); await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shellStatus === "ready")
      expect(await h.store.teamShellOutput("ses_a", "sh_final")).toMatchObject({ text: "first" })
      live = false
      h.relay.pushEvent("ses_a", { type: "session.execution.succeeded", created: 10, data: {} })
      await waitFor(() => h.store.state().team?.shells.length === 0)
      expect(await h.store.teamShellOutput("ses_a", "sh_final", 5)).toMatchObject({ text: "final", cursor: 10 })
      const reads = h.relay.requests.filter((request) => request.operation === "shell.output").length
      await expect(h.store.teamShellOutput("ses_foreign", "sh_final")).rejects.toThrow("not in this family")
      expect(h.relay.requests.filter((request) => request.operation === "shell.output")).toHaveLength(reads)
      await h.store.selectSession("ses_b")
      await expect(h.store.teamShellOutput("ses_a", "sh_final")).rejects.toThrow("not in this family")
    } finally { await h.stop() }
  })

  test("a background shell counts without an active subagent, stays resident during refresh and updates on terminal work", async () => {
    let exited = false
    let hold = false
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    let reads = 0
    const shell = { id: "sh_fixture", ownerID: "ses_a", command: "fixture", status: "running", startedAt: 1 }
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined, (request) => {
      if (request.operation === "session.team.shell.list") { reads++; return hold ? held.promise : { ok: true, value: { data: [{ ...shell, status: exited ? "exited" : "running" }] } } }
      if (request.operation === "session.status") return { ok: true, value: { running: ["ses_a"], attention: [] } }
      return "default"
    })
    try {
      h.store.watchTeam(true); await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shellStatus === "ready")
      expect(h.store.state().team).toMatchObject({ activeTotal: 0, shells: [{ status: "running" }] })
      expect(h.store.state().view?.executionStarted).toBeUndefined()
      hold = true
      h.relay.pushEvent("ses_a", { type: "session.execution.succeeded", created: 10, data: {} })
      await waitFor(() => reads >= 2)
      expect(h.store.state().team).toMatchObject({ shellStatus: "ready", shells: [{ status: "running" }] })
      expect(h.store.state().view?.status).toBe("running")
      held.resolve({ ok: true, value: { data: [{ ...shell, status: "running" }] } }); hold = false
      await waitFor(() => h.store.state().view?.activeAt === 10)
      exited = true
      h.relay.pushStatus([], [])
      await waitFor(() => h.store.state().team?.shells[0]?.status === "exited")
      expect(h.store.state().view?.status).toBe("idle")
    } finally { held.resolve("default"); await h.stop() }
  })

  test("Team controls read bounded family economics, cancel and answer tasks, kill shells, and create BTW", async () => {
    const test = await setup(() => ({ ok: true, value: { data: [{ ...task("ses_child"), state: "waiting", question: { id: "qst_1", text: "Which scope?", time: 2 } }], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }), undefined,
      (request) => {
        if (request.operation === "session.team.economics") return { ok: true, value: { data: [{ sessionID: "ses_child", cost: 0.25,
          tokens: { input: 10, output: 5, reasoning: 2, cache: { read: 3, write: 0 } }, cacheHitRatio: 0.75, contextTotal: 800, contextLimit: 2_000, cacheRead: 3, cacheWrite: 0 }] } }
        if (request.operation === "session.team.shell.list") return { ok: true, value: { data: [{ id: "sh_child", ownerID: "ses_child", command: "bun test", status: "running", startedAt: 1 },
          { id: "sh_check", ownerID: "ses_child", command: "bun typecheck", status: "running", startedAt: 2 }] } }
        if (request.operation === "session.side-chat.list") return { ok: true, value: { data: [{ id: "ses_btw", title: "Side question", updatedAt: 3 }], cursor: {} } }
        if (request.operation === "session.subagent.answer") return { ok: true, value: { data: { ...task("ses_child"), state: "running", revision: 2 } } }
        if (request.operation === "session.subagent.cancel") return { ok: true, value: { data: { ...task("ses_child"), state: "cancelling", revision: 3 } } }
        if (request.operation === "session.team.shell.control" && request.input?.action === "stop") return { ok: true, value: {} }
        if (request.operation === "session.side-chat.create") return { ok: true, value: { data: { id: request.input?.id, parentID: "ses_a", agent: "btw", title: "New side chat", time: { created: 4, updated: 4 } } } }
        return "default"
      })
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      await test.store.loadTeamControls()
      await waitFor(() => test.store.state().team?.tasks[0]?.cacheHitRatio === 0.75)
      expect(test.store.state().team?.tasks[0]).toMatchObject({ question: { id: "qst_1" }, tokens: 20, cost: 0.25, contextTotal: 800, cacheRead: 3 })
      expect(test.store.state().team).toMatchObject({ shellStatus: "ready", sideChatStatus: "ready", shells: [{ id: "sh_child", ownerID: "ses_child" }, { id: "sh_check", status: "running" }], sideChats: [{ id: "ses_btw" }] })
      const original = test.store.state().view!
      test.store.container.setState((current) => ({ ...current, view: { ...original, requests: [{ kind: "permission", id: "perm_first", action: "write", resources: [], askedAt: 1 }] } }))
      expect(await test.store.answerSubagent("ses_child", "qst_1", "staging")).toMatchObject({ status: "failed", message: expect.stringContaining("pending requests") })
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.answer")).toHaveLength(0)
      test.store.container.setState((current) => ({ ...current, view: original }))
      expect(await test.store.answerSubagent("ses_child", "qst_1", "staging")).toMatchObject({ status: "ok" })
      expect(test.store.state().team?.tasks[0]?.state).toBe("running")
      expect(await test.store.cancelSubagent("ses_child")).toMatchObject({ status: "ok" })
      expect(test.store.state().team?.tasks[0]?.state).toBe("cancelling")
      expect(await test.store.killTeamShell("sh_child")).toMatchObject({ status: "ok" })
      expect(test.store.state().team?.shells.map((shell) => [shell.id, shell.status])).toEqual([["sh_child", "running"], ["sh_check", "running"]])
      expect(await test.store.killTeamShell("sh_check")).toMatchObject({ status: "ok" })
      expect(test.store.state().team?.shells.map((shell) => [shell.id, shell.status])).toEqual([["sh_child", "running"], ["sh_check", "running"]])
      expect(test.relay.requests.filter((request) => request.operation === "session.team.shell.control").map((request) => request.input)).toEqual([{ shellID: "sh_child", action: "stop" }, { shellID: "sh_check", action: "stop" }])
      expect(await test.store.createSideChat()).toMatchObject({ status: "ok" })
      expect(test.relay.requests.filter((request) => request.operation === "session.side-chat.create")).toHaveLength(1)
      expect(test.relay.requests.filter((request) => request.operation === "session.family.activity")).toEqual([])
    } finally { await test.stop() }
  })

  test("a side chat reply is sent once to the chosen chat, and a Session that is not a side chat of the open one is refused", async () => {
    const h = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => {
        if (request.operation === "session.side-chat.list") return { ok: true, value: { data: [{ id: "ses_btw", title: "First", updatedAt: 3 }, { id: "ses_btw_2", title: "Second", updatedAt: 4 }], cursor: {} } }
        return "default"
      })
    try {
      h.store.watchTeam(true); await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.status === "ready")
      await h.store.loadTeamControls()
      await waitFor(() => h.store.state().team?.sideChats.length === 2)
      expect(await h.store.replyInSession("ses_btw_2", "  Which branch?  ")).toBeUndefined()
      for (const [sessionID, text] of [["ses_child", "no"], ["ses_elsewhere", "no"], ["ses_a", "no"], ["ses_btw", "   "]] as const)
        expect(await h.store.replyInSession(sessionID, text)).toBe("Choose a side chat of this Session.")
      const prompts = h.relay.requests.filter((request) => request.operation === "session.prompt")
      expect(prompts).toHaveLength(1)
      expect(prompts[0]).toMatchObject({ sessionID: "ses_btw_2", input: { text: "Which branch?", delivery: "steer" } })
    } finally { await h.stop() }
  })

  test("a background team refresh keeps every task's usage and never raises the older-page loading flag", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    let reads = 0
    const page = { ok: true as const, value: { data: [{ ...task("ses_child"), time: { created: 1, updated: 9 } }], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }
    const test = await setup(() => ++reads === 1 ? page : held.promise, undefined, (request) =>
      request.operation === "session.team.economics" ? { ok: true, value: { data: [{ sessionID: "ses_child", cost: 0.25,
        tokens: { input: 10, output: 5, reasoning: 2, cache: { read: 3, write: 0 } }, cacheHitRatio: 0.75, contextTotal: 800, contextLimit: 2_000, cacheRead: 3, cacheWrite: 0 }] } } : "default")
    const loading: boolean[] = []
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      await test.store.loadTeamControls()
      await waitFor(() => test.store.state().team?.tasks[0]?.tokens === 20)
      test.store.subscribe(() => loading.push(test.store.state().team?.pageLoading === true))
      test.relay.pushEvent("ses_a", { id: "evt_team_refresh", type: "session.tool.success", durable: { aggregateID: "ses_a", seq: 1, version: 1 },
        data: { sessionID: "ses_a", assistantMessageID: "msg_1", callID: "call_1", structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false } })
      await waitFor(() => reads === 2)
      expect(test.store.state().team?.refreshing).toBe(true)
      held.resolve({ ok: true, value: { data: [{ ...task("ses_child"), time: { created: 1, updated: 11 } }], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } })
      await waitFor(() => test.store.state().team?.tasks[0]?.updatedAt === 11)
      expect(test.store.state().team?.tasks[0]).toMatchObject({ tokens: 20, cost: 0.25, contextTotal: 800, contextLimit: 2_000, cacheHitRatio: 0.75, cacheRead: 3, cacheWrite: 0 })
      expect(test.store.state().team).toMatchObject({ refreshing: false, pageLoading: false })
      expect(loading.includes(true)).toBe(false)
    } finally { held.resolve("default"); await test.stop() }
  })

  test("usage is marked loading only while its read is open, and stays unreported when the read fails", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    let economics = 0
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }), undefined, (request) => {
      if (request.operation !== "session.team.economics") return "default"
      return ++economics === 1 ? held.promise : { ok: false, code: "internal_error", message: "economics unavailable" }
    })
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      expect(test.store.state().team?.economicsLoading).toBeFalsy()
      const controls = test.store.loadTeamControls()
      await waitFor(() => test.store.state().team?.economicsLoading === true)
      held.resolve({ ok: false, code: "internal_error", message: "economics unavailable" })
      await controls
      expect(test.store.state().team?.economicsLoading).toBe(false)
      expect(test.store.state().team?.economicsUnsupported).toBeFalsy()
      expect(test.store.state().team?.tasks[0]?.tokens).toBeUndefined()
    } finally { held.resolve("default"); await test.stop() }
  })

  test("a lost connection keeps the rows, shells, side chats and family activity ready on screen and re-fetches in place on reopen", async () => {
    let subagentReads = 0
    let shellReads = 0
    let sideChatReads = 0
    let familyReads = 0
    const test = await setup(() => {
      subagentReads += 1
      return { ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }
    }, undefined, (request) => {
      if (request.operation === "session.team.economics") return { ok: true, value: { data: [{ sessionID: "ses_child", cost: 0.25, tokens: { input: 1, output: 1, reasoning: 0, cache: { read: 0, write: 0 } } }] } }
      if (request.operation === "session.team.shell.list") {
        shellReads += 1
        return { ok: true, value: { data: [{ id: shellReads === 1 ? "sh_child" : "sh_fresh", ownerID: "ses_child", command: "bun test", status: "running", startedAt: 1 }] } }
      }
      if (request.operation === "session.side-chat.list") {
        sideChatReads += 1
        return { ok: true, value: { data: [{ id: sideChatReads === 1 ? "ses_btw" : "ses_btw_2", title: "Side question", updatedAt: 3 }], cursor: {} } }
      }
      if (request.operation === "session.family.activity") {
        familyReads += 1
        return { ok: true, value: { data: [{ sessionID: "ses_a", executing: false }, { sessionID: "ses_child", executing: true }] } }
      }
      return "default"
    })
    try {
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready" && test.store.state().familyActivity?.status === "ready")
      await test.store.loadTeamControls()
      await waitFor(() => test.store.state().team?.sideChatStatus === "ready" && test.store.state().team?.tasks[0]?.tokens === 2)
      const statuses: { readonly team?: string; readonly shell?: string; readonly sideChat?: string; readonly family?: string }[] = []
      const unsubscribe = test.store.subscribe(() => statuses.push({
        team: test.store.state().team?.status,
        shell: test.store.state().team?.shellStatus,
        sideChat: test.store.state().team?.sideChatStatus,
        family: test.store.state().familyActivity?.status,
      }))
      try {
        test.relay.dropConnections(1006, "")
        await waitFor(() => test.store.state().transport.kind !== "open")
        expect(test.store.state().team).toMatchObject({ status: "ready", shellStatus: "ready", sideChatStatus: "ready", pageLoading: false, refreshing: false,
          tasks: [{ sessionID: "ses_child", tokens: 2 }], shells: [{ id: "sh_child" }], sideChats: [{ id: "ses_btw" }] })
        expect(test.store.state().familyActivity?.status).toBe("ready")
        await waitFor(() => test.store.state().transport.kind === "open" && subagentReads >= 2 && familyReads >= 2 &&
          test.store.state().team?.shells[0]?.id === "sh_fresh" && test.store.state().team?.sideChats[0]?.id === "ses_btw_2")
        expect(test.store.state().team).toMatchObject({ status: "ready", shellStatus: "ready", sideChatStatus: "ready",
          shells: [{ id: "sh_fresh" }], sideChats: [{ id: "ses_btw_2" }] })
      } finally { unsubscribe() }
      expect(statuses.every((entry) => entry.team === "ready" && entry.shell === "ready" && entry.sideChat === "ready" && entry.family === "ready")).toBe(true)
    } finally { await test.stop() }
  }, pacedFlowTimeoutMs)

  test("watching task facts in Conversation never starts Office activity polling", async () => {
    const clock = createRemoteStoreClock()
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined, undefined, clock)
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      await clock.advanceBy(10_000)
      expect(test.sent.filter((operation) => operation === "session.family.activity")).toEqual([])
    } finally { await test.stop() }
  })

  test("active Office is event driven even when a family stays running", async () => {
    const clock = createRemoteStoreClock()
    let reads = 0
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => request.operation === "session.family.activity" ? { ok: true, value: { data: [
        { sessionID: "ses_a", executing: false },
        { sessionID: "ses_child", executing: true, activity: ++reads === 1 ? { kind: "tool", room: "qa", text: "Running bun test" }
          : { kind: "tool", room: "research", text: "Reading store.ts" } },
      ] } } : "default", clock)
    try {
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().familyActivity?.status === "ready")
      expect(test.store.state().familyActivity?.members).toMatchObject([{ sessionID: "ses_a", executing: false }, { sessionID: "ses_child", executing: true }])
      expect(test.relay.requests.filter((request) => request.operation === "session.family.activity")).toMatchObject([{ sessionID: "ses_a", input: { sessionIDs: ["ses_child"] } }])
      await clock.advanceBy(60_000)
      expect(test.sent.filter((operation) => operation === "session.family.activity")).toHaveLength(1)
      test.relay.pushStatus(["ses_a"], [])
      await waitFor(() => test.store.state().familyActivity?.members[1]?.activity?.text === "Reading store.ts")
      expect(reads).toBe(2)
      await clock.advanceBy(60_000)
      expect(test.sent.filter((operation) => operation === "session.family.activity")).toHaveLength(2)
      test.relay.pushStatus(["ses_a"], [])
      await waitFor(() => reads === 3)
      test.store.watchFamilyActivity(false)
      test.relay.pushStatus([], [])
      await waitFor(() => test.store.state().sessionStatus?.running.has("ses_a") === false)
      await clock.advanceBy(10_000)
      expect(test.sent.filter((operation) => operation === "session.family.activity")).toHaveLength(3)
    } finally { await test.stop() }
  })

  test("an older connector marks family activity unsupported instead of inventing child work", async () => {
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => request.operation === "session.family.activity" ? { ok: false, code: "unknown_operation", message: "Update YCoding" } : "default")
    try {
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().familyActivity?.status === "unsupported")
      expect(test.store.state().familyActivity?.members).toEqual([])
      expect(test.store.state().team?.tasks).toMatchObject([{ sessionID: "ses_child" }])
    } finally { await test.stop() }
  })
  test("a connector without subagent reads is reported as unsupported, not as a failed load", async () => {
    const test = await setup(() => ({ ok: false, code: "unknown_operation", message: "Unknown operation" }))
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status !== "loading")
      expect(test.store.state().team?.status).toBe("unsupported")
      expect(test.store.state().team?.tasks).toEqual([])
    } finally { await test.stop() }
  })
  test("a transient family activity error stays retryable rather than asking for an update", async () => {
    const clock = createRemoteStoreClock()
    let reads = 0
    const test = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => request.operation !== "session.family.activity" ? "default" : ++reads === 1
        ? { ok: false, code: "internal_error", message: "Temporary backend failure" }
        : { ok: true, value: { data: [{ sessionID: "ses_a", executing: false }] } }, clock)
    try {
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().familyActivity?.status === "error")
      await clock.advanceBy(2_999)
      expect(test.sent.filter((operation) => operation === "session.family.activity")).toHaveLength(1)
      await clock.advanceBy(1)
      await waitFor(() => test.store.state().familyActivity?.status === "ready")
      expect(reads).toBe(2)
    } finally { await test.stop() }
  })

  test("an unknown family activity outcome retries and later restores reported work", async () => {
    const clock = createRemoteStoreClock()
    let reads = 0
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => request.operation !== "session.family.activity" ? "default" : ++reads === 1
        ? "silent"
        : { ok: true, value: { data: [
          { sessionID: "ses_a", executing: false },
          { sessionID: "ses_child", executing: true, activity: { kind: "tool", room: "developer", text: "Editing store.ts" } },
        ] } }, clock)
    try {
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().familyActivity?.status !== "loading", 7_000)
      expect(test.store.state().familyActivity?.status).toBe("error")
      expect(test.sent.filter((operation) => operation === "session.family.activity")).toHaveLength(1)
      await clock.advanceBy(2_999)
      expect(test.sent.filter((operation) => operation === "session.family.activity")).toHaveLength(1)
      await clock.advanceBy(1)
      await waitFor(() => test.store.state().familyActivity?.status === "ready")
      expect(reads).toBe(2)
      expect(test.store.state().familyActivity?.members).toMatchObject([{ sessionID: "ses_a", executing: false }, {
        sessionID: "ses_child", executing: true, activity: { text: "Editing store.ts" },
      }])
      expect(projectOffice(officeInputFromRemote(test.store.state()), defaultOfficePreferences).actors.find((actor) => actor.sessionID === "ses_child")?.status).not.toBe("unknown")
    } finally { await test.stop() }
  }, 12_000)

  test("idle Office is quiet and only its root wakes a coalesced activity read", async () => {
    const clock = createRemoteStoreClock()
    const gate = Promise.withResolvers<RelayHandlerOutcome>()
    const idle = { ok: true, value: { data: [{ sessionID: "ses_a", executing: false }] } } as const
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => request.operation !== "session.family.activity" ? "default" : count("session.family.activity") === 2 ? gate.promise : idle, clock)
    const count = (operation: string) => h.sent.filter((name) => name === operation).length
    try {
      h.store.watchTeam(true)
      h.store.watchFamilyActivity(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().familyActivity?.status === "ready" && h.store.state().team?.shellStatus === "ready")
      await clock.advanceBy(60_000)
      expect(count("session.family.activity")).toBe(1)
      h.relay.pushStatus(["ses_other"], [])
      await waitFor(() => h.store.state().sessionStatus?.running.has("ses_other") === true)
      expect(count("session.team.shell.list")).toBe(1)
      expect(count("session.family.activity")).toBe(1)
      h.relay.pushStatus(["ses_a"], [])
      await waitFor(() => h.relay.requests.filter((request) => request.operation === "session.family.activity").length === 2)
      h.relay.pushStatus([], [])
      h.relay.pushStatus(["ses_a"], [])
      h.relay.pushStatus(["ses_barrier"], [])
      await waitFor(() => h.store.state().sessionStatus?.running.has("ses_barrier") === true)
      expect(count("session.family.activity")).toBe(2)
      gate.resolve({ ok: true, value: { data: [{ sessionID: "ses_a", executing: true }] } })
      await waitFor(() => count("session.family.activity") === 3 && h.store.state().familyActivity?.members[0]?.executing === false)
      await clock.advanceBy(60_000)
      expect(count("session.family.activity")).toBe(3)
    } finally { gate.resolve(idle); await h.stop() }
  })

  test("disconnect cancels the Office activity retry", async () => {
    const clock = createRemoteStoreClock()
    const test = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => request.operation === "session.family.activity" ? { ok: false, code: "internal_error", message: "Temporary failure" } : "default", clock)
    try {
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().familyActivity?.status === "error")
      const before = test.sent.filter((operation) => operation === "session.family.activity").length
      expect(clock.pendingDelays()).toContain(3_000)
      test.store.disconnect()
      await clock.advanceBy(10_000)
      expect(test.sent.filter((operation) => operation === "session.family.activity")).toHaveLength(before)
    } finally { await test.stop() }
  })

  test("the one family read includes a selected child from a later task page", async () => {
    const test = await setup((_operation, _id, cursor) => ({ ok: true, value: {
      data: Array.from({ length: 10 }, (_, index) => task(`ses_${String(index + (cursor ? 10 : 0)).padStart(2, "0")}`)),
      summary: { total: 20, active: 0, running: 0, waiting: 0 }, cursor: cursor ? {} : { next: "more" },
    } }), (id) => ({ session: { id, parentID: id === "ses_a" ? undefined : "ses_a", title: id, time: { created: 1, updated: 2 } },
      messages: [], watermark: { seq: 0 }, sourceEpoch: "epoch_1" }), (request) => request.operation === "session.family.activity"
      ? { ok: true, value: { data: [{ sessionID: "ses_a", executing: false },
        ...(Array.isArray(request.input?.sessionIDs) ? request.input.sessionIDs.map((id) => ({ sessionID: id, executing: false })) : [])] } } : "default")
    try {
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      await test.store.loadMoreTeam()
      await waitFor(() => test.store.state().team?.tasks.length === 20)
      await test.store.selectSession("ses_19")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.family.activity" &&
        Array.isArray(request.input?.sessionIDs) && request.input.sessionIDs.includes("ses_19")), 5_000)
      const ids = test.relay.requests.findLast((request) => request.operation === "session.family.activity")?.input?.sessionIDs
      expect(ids).toContain("ses_19")
      expect(Array.isArray(ids) ? ids.length : Infinity).toBeLessThanOrEqual(15)
    } finally { await test.stop() }
  }, 20_000)

  test("selecting a child in the same root retains its ready team and family activity", async () => {
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), (id) => ({
      session: { id, parentID: id === "ses_child" ? "ses_a" : undefined, title: id, time: { created: 1, updated: 2 } }, messages: [], watermark: { seq: 0 }, sourceEpoch: "epoch_1",
    }), (request) => request.operation === "session.family.activity" ? { ok: true, value: { data: [
      { sessionID: "ses_a", executing: false }, { sessionID: "ses_child", executing: true, activity: { kind: "tool", room: "developer", text: "Editing app.ts" } },
    ] } } : "default")
    try {
      test.store.watchTeam(true)
      test.store.watchFamilyActivity(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready" && test.store.state().familyActivity?.status === "ready")
      const rows = test.store.state().team?.tasks
      const family = test.store.state().familyActivity?.members
      const selecting = test.store.selectSession("ses_child")
      expect(test.store.state().team?.tasks).toEqual(rows)
      expect(test.store.state().familyActivity?.members).toEqual(family)
      await selecting
      await waitFor(() => test.store.state().team?.status === "ready")
      expect(test.store.state().team?.tasks).toEqual(rows)
      expect(test.store.state().familyActivity?.members).toEqual(family)
    } finally { await test.stop() }
  }, pacedFlowTimeoutMs)
  test("a history size failure still loads todos, requests, and the selected root team", async () => {
    const todos = [{ content: "Check output", status: "in_progress", priority: "high" }] as const
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }),
      undefined, (request) => {
        if (request.operation === "session.snapshot") return { ok: false, code: "not_found", message: "History exceeds the relay response limit" }
        if (request.operation === "session.todo.list") return { ok: true, value: { data: todos } }
        if (request.operation === "session.permission.list") return { ok: true, value: { data: [{ id: "per_1", sessionID: "ses_a", action: "shell", resources: ["test"] }] } }
        return "default"
      })
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready" && test.store.state().todos?.length === 1)
      expect(test.store.state().notice).toContain("History exceeds")
      expect(test.store.state().view?.messages).toEqual([])
      expect(test.store.state().todos).toEqual(todos)
      expect(test.store.state().view?.requests).toMatchObject([{ id: "per_1", kind: "permission" }])
      expect(test.store.state().team?.tasks).toMatchObject([{ sessionID: "ses_child" }])
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.list").map((request) => request.sessionID)).toEqual(["ses_a"])
      test.relay.pushEvent("ses_a", { type: "session.step.started", data: { assistantMessageID: "msg_live", agent: "god", model: { providerID: "openai", id: "gpt-6" } } })
      await waitFor(() => test.store.state().view?.messages.some((message) => message.id === "msg_live") === true)
    } finally { await test.stop() }
  })
  test("a pending or failed refresh retains the ready Office roster", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    let reads = 0
    const test = await setup(() => ++reads === 1
      ? { ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }
      : held.promise)
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      test.relay.pushEvent("ses_a", { id: "evt_team_refresh", type: "session.tool.success", durable: { aggregateID: "ses_a", seq: 1, version: 1 },
        data: { sessionID: "ses_a", assistantMessageID: "msg_1", callID: "call_1", structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false } })
      await waitFor(() => reads === 2)
      expect(test.store.state().team).toMatchObject({ status: "ready", tasks: [{ sessionID: "ses_child" }] })
      held.resolve({ ok: false, code: "internal_error", message: "Unavailable" })
      await waitFor(() => test.store.state().team?.pageLoading === false)
      expect(test.store.state().team).toMatchObject({ status: "ready", tasks: [{ sessionID: "ses_child" }] })
    } finally { held.resolve("default"); await test.stop() }
  })

  for (const action of ["cancel", "answer"] as const) {
    test(`a late ${action} reply preserves the newer terminal roster revision`, async () => {
      const held = Promise.withResolvers<RelayHandlerOutcome>()
      const operation = `session.subagent.${action}`
      const waiting = { ...task("ses_child", "ses_a", "waiting"), question: { id: "qst_1", text: "Which scope?", time: 2 } }
      const terminal = { ...task("ses_child", "ses_a", "completed"), revision: 3 }
      let reads = 0
      const h = await setup(() => ({ ok: true, value: { data: [++reads === 1 ? waiting : terminal],
        summary: { total: 1, active: reads === 1 ? 1 : 0, running: 0, waiting: reads === 1 ? 1 : 0 }, cursor: {} } }),
        undefined, (request) => request.operation === operation ? held.promise : "default")
      try {
        h.store.watchTeam(true)
        await h.store.selectSession("ses_a")
        await waitFor(() => h.store.state().team?.status === "ready")
        const reply = action === "cancel" ? h.store.cancelSubagent("ses_child") : h.store.answerSubagent("ses_child", "qst_1", "staging")
        await waitFor(() => h.relay.requests.some((request) => request.operation === operation && request.sessionID === "ses_a" && request.input?.childID === "ses_child"))
        h.relay.pushEvent("ses_a", { id: "evt_refresh", type: "session.tool.success", durable: { aggregateID: "ses_a", seq: 1, version: 1 },
          data: { sessionID: "ses_a", assistantMessageID: "msg_1", callID: "call_1", structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false } })
        await waitFor(() => h.store.state().team?.tasks[0]?.revision === 3)
        held.resolve({ ok: true, value: { data: { ...task("ses_child", "ses_a", action === "cancel" ? "cancelling" : "running"), revision: 2 } } })
        expect((await reply).status).toBe("ok")
        expect(h.store.state().team?.tasks[0]).toMatchObject({ state: "completed", revision: 3 })
      } finally { held.resolve("default"); await h.stop() }
    })
  }

  test("a completed roster refresh keeps a cancellation confirmed after the read began", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const ready = { ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } } as const
    let reads = 0
    const h = await setup(() => ++reads === 1 ? ready : held.promise, undefined,
      (request) => request.operation === "session.subagent.cancel" ? { ok: true, value: { data: { ...task("ses_child", "ses_a", "cancelling"), revision: 2 } } } : "default")
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.status === "ready")
      h.relay.pushEvent("ses_a", { id: "evt_refresh", type: "session.tool.success", durable: { aggregateID: "ses_a", seq: 1, version: 1 },
        data: { sessionID: "ses_a", assistantMessageID: "msg_1", callID: "call_1", structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false } })
      await waitFor(() => reads === 2)
      expect((await h.store.cancelSubagent("ses_child")).status).toBe("ok")
      held.resolve(ready)
      await waitFor(() => h.store.state().team?.refreshing === false)
      expect(h.store.state().team?.tasks[0]).toMatchObject({ state: "cancelling", revision: 2 })
    } finally { held.resolve("default"); await h.stop() }
  })

  test("a refresh queued behind an in-flight read keeps the ready Office roster", async () => {
    const second = Promise.withResolvers<RelayHandlerOutcome>()
    const third = Promise.withResolvers<RelayHandlerOutcome>()
    const ready: RelayHandlerOutcome = { ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }
    let reads = 0
    const test = await setup(() => {
      reads += 1
      if (reads === 1) return ready
      return reads === 2 ? second.promise : third.promise
    })
    const cue = (seq: number) => test.relay.pushEvent("ses_a", { id: `evt_team_refresh_${seq}`, type: "session.tool.success", durable: { aggregateID: "ses_a", seq, version: 1 },
      data: { sessionID: "ses_a", assistantMessageID: "msg_1", callID: `call_${seq}`, structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false } })
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      cue(1)
      await waitFor(() => reads === 2)
      cue(2)
      await waitFor(() => test.store.state().view?.watermark === 2)
      second.resolve(ready)
      await waitFor(() => reads === 3)
      expect(test.store.state().team).toMatchObject({ status: "ready", tasks: [{ sessionID: "ses_child" }] })
      third.resolve(ready)
      await waitFor(() => test.store.state().team?.pageLoading === false)
      expect(test.store.state().team).toMatchObject({ status: "ready", tasks: [{ sessionID: "ses_child" }] })
    } finally { second.resolve("default"); third.resolve("default"); await test.stop() }
  })

  test("disabling Office during a pending snapshot cannot recreate team state on failure", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await setup(() => "default", undefined,
      (request) => request.operation === "session.snapshot" ? held.promise : "default")
    try {
      test.store.watchTeam(true)
      const selecting = test.store.selectSession("ses_a")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.snapshot"))
      test.store.watchTeam(false)
      held.resolve({ ok: false, code: "internal_error", message: "Snapshot unavailable" })
      await selecting
      expect(test.store.state().team).toBeUndefined()
      expect(test.store.state().teamCues).toEqual([])
    } finally { held.resolve("default"); await test.stop() }
  })

  test("mounting Office on the snapshot notification requests the first page once", async () => {
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }))
    let watching = false
    const unsubscribe = test.store.subscribe(() => {
      if (watching || test.store.state().view?.watermark !== 0) return
      watching = true
      test.store.watchTeam(true)
    })
    try {
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      await Bun.sleep(20)
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.list")).toHaveLength(1)
    } finally { unsubscribe(); await test.stop() }
  })

  test("reopening the same root revalidates unsupported family reads on the new connection", async () => {
    let supported = false
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined, (request) => {
      if (!["session.team.shell.list", "session.family.activity"].includes(request.operation)) return "default"
      if (!supported) return { ok: false, code: "unknown_operation", message: "Update YCoding" }
      return { ok: true, value: { data: request.operation === "session.family.activity" ? [{ sessionID: "ses_a", executing: false }] : [] } }
    })
    try {
      h.store.watchTeam(true)
      h.store.watchFamilyActivity(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().familyActivity?.status === "unsupported" && h.store.state().team?.shellStatus === "unsupported")
      supported = true
      h.relay.dropConnections(1006, "")
      await waitFor(() => h.store.state().familyActivity?.status === "ready" && h.store.state().team?.shellStatus === "ready")
      expect(h.store.state().familyActivity?.members).toEqual([{ sessionID: "ses_a", executing: false }])
    } finally { await h.stop() }
  })

  test("a replacement Office watcher can publish before the abandoned read settles", async () => {
    const old = Promise.withResolvers<RelayHandlerOutcome>()
    let reads = 0
    const h = await setup(() => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }), undefined,
      (request) => request.operation !== "session.family.activity" ? "default" : ++reads === 1 ? old.promise
        : { ok: true, value: { data: [{ sessionID: "ses_a", executing: false }] } })
    try {
      h.store.watchTeam(true)
      h.store.watchFamilyActivity(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => reads === 1)
      h.store.watchFamilyActivity(false)
      h.store.watchFamilyActivity(true)
      await waitFor(() => h.store.state().familyActivity?.status === "ready")
      old.resolve({ ok: true, value: { data: [{ sessionID: "ses_a", executing: true }] } })
      h.relay.pushStatus(["ses_barrier"], [])
      await waitFor(() => h.store.state().sessionStatus?.running.has("ses_barrier") === true)
      expect(h.store.state().familyActivity?.members).toEqual([{ sessionID: "ses_a", executing: false }])
      expect(reads).toBe(2)
    } finally { old.resolve("default"); await h.stop() }
  })

  test("a disabled and re-enabled watcher cannot publish its predecessor's page", async () => {
    const old = Promise.withResolvers<RelayHandlerOutcome>()
    let reads = 0
    const test = await setup(() => ++reads === 1 ? old.promise :
      { ok: true, value: { data: [task("ses_new")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } })
    try {
      await test.store.selectSession("ses_a")
      test.store.watchTeam(true)
      await waitFor(() => reads === 1)
      test.store.watchTeam(false)
      test.store.watchTeam(true)
      old.resolve({ ok: true, value: { data: [task("ses_old")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } })
      await waitFor(() => test.store.state().team?.status === "ready")
      expect(test.store.state().team?.tasks.map((item) => item.sessionID)).toEqual(["ses_new"])
      expect(reads).toBe(2)
    } finally { old.resolve("default"); await test.stop() }
  })

  test("does not spend a task-page request in Conversation, and fences a disabled watcher", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await setup(() => held.promise)
    try {
      await test.store.selectSession("ses_a")
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.list")).toEqual([])
      expect(test.store.state().team).toBeUndefined()
      test.store.watchTeam(true)
      await waitFor(() => test.relay.requests.filter((request) => request.operation === "session.subagent.list").length === 1)
      test.store.watchTeam(false)
      held.resolve({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } })
      await Bun.sleep(20)
      expect(test.store.state().team).toBeUndefined()
      expect(test.store.state().teamCues).toEqual([])
      await test.store.selectSession("ses_b")
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.list")).toHaveLength(1)
      test.relay.pushEvent("ses_b", { id: "evt_after_disable", type: "session.synthetic", durable: { aggregateID: "ses_b", seq: 1, version: 1 },
        data: { sessionID: "ses_b", text: "Report", metadata: { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 1 } } })
      await Bun.sleep(20)
      expect(test.store.state().teamCues).toEqual([])
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.list")).toHaveLength(1)
    } finally { held.resolve("default"); await test.stop() }
  })

  test("retains only a recorded parent ID from Session info", () => {
    expect(readSessionInfo({ id: "ses_child", parentID: "ses_parent", title: "Child", time: { updated: 2 } })?.parentID).toBe("ses_parent")
    expect(readSessionInfo({ id: "ses_child", parentID: 42 })?.parentID).toBeUndefined()
  })

  test("does not animate an event observed inside the initial snapshot hydration window", async () => {
    const held = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }),
      undefined, (request) => request.operation === "session.snapshot" ? held.promise : "default")
    try {
      test.store.watchTeam(true)
      const selecting = test.store.selectSession("ses_a")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.snapshot"))
      test.relay.pushEvent("ses_a", { id: "evt_during", type: "session.tool.success", durable: { aggregateID: "ses_a", seq: 1, version: 1 },
        data: { sessionID: "ses_a", assistantMessageID: "msg_1", callID: "call_1", structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false } })
      await Bun.sleep(20)
      expect(test.store.state().teamCues).toEqual([])
      held.resolve({ ok: true, value: { sourceEpoch: "epoch_1", session: { id: "ses_a", title: "Root", time: { created: 1, updated: 1 } },
        messages: [], watermark: { seq: 1 } } })
      await selecting
      await waitFor(() => test.store.state().team?.status === "ready")
      expect(test.store.state().teamCues).toEqual([])
    } finally { held.resolve("default"); await test.stop() }
  })

  test("keeps a late team page out of a new selection and a replaced device", async () => {
    const old = Promise.withResolvers<RelayHandlerOutcome>()
    const test = await setup((_operation, parent) => parent === "ses_a" ? old.promise :
      { ok: true, value: { data: [task("ses_b_child", "ses_b")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } })
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.relay.requests.some((request) => request.operation === "session.subagent.list" && request.sessionID === "ses_a"))
      await test.store.selectSession("ses_b")
      expect(test.store.state().team).toMatchObject({ rootID: "ses_b", status: "loading", tasks: [] })
      old.resolve({ ok: true, value: { data: [task("ses_old")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } })
      await waitFor(() => test.store.state().team?.status === "ready")
      expect(test.store.state().team?.tasks.map((item) => item.sessionID)).toEqual(["ses_b_child"])
      test.store.connect("dev_2")
      expect(test.store.state().team).toBeUndefined()
      expect(test.store.state().teamCues).toEqual([])
    } finally { old.resolve("default"); await test.stop() }
  })

  for (const mode of ["page", "page with a trailing invalidation", "roster refresh"] as const) {
    test(`same-family selection retires a held ${mode}`, async () => {
      const held = Promise.withResolvers<RelayHandlerOutcome>()
      const cursors: unknown[] = []
      const page = (id: string, first = false): RelayHandlerOutcome => ({ ok: true, value: {
        data: [task(id)], summary: { total: 2, active: 2, running: 2, waiting: 0 }, cursor: first ? { next: "more" } : {},
      } })
      const h = await setup((_operation, root, cursor) => {
        expect(root).toBe("ses_a")
        cursors.push(cursor)
        if (cursors.length === 2) return held.promise
        return cursor === undefined ? page("ses_child", true) : page("ses_next")
      }, (id) => ({ session: { id, parentID: id === "ses_child" ? "ses_a" : undefined, title: id, time: { created: 1, updated: 2 } },
        messages: [], watermark: { seq: 0 }, sourceEpoch: "epoch_1" }))
      try {
        h.store.watchTeam(true)
        await h.store.selectSession("ses_a")
        await waitFor(() => h.store.state().team?.status === "ready")
        const abandoned = mode === "roster refresh" ? undefined : h.store.loadMoreTeam()
        if (abandoned) await waitFor(() => cursors.length === 2)
        if (mode !== "page") {
          h.relay.pushEvent("ses_a", { id: "evt_refresh", type: "session.tool.success", durable: { aggregateID: "ses_a", seq: 1, version: 1 },
            data: { sessionID: "ses_a", assistantMessageID: "msg_1", callID: "call_1", structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false } })
          await waitFor(() => h.store.state().view?.watermark === 1)
        }
        await waitFor(() => cursors.length === 2)
        expect(h.store.state().team).toMatchObject({ pageLoading: mode !== "roster refresh", refreshing: mode === "roster refresh" })
        const selecting = h.store.selectSession("ses_child")
        expect(h.store.state().team).toMatchObject({ pageLoading: false, refreshing: false })
        await selecting
        expect(h.store.state().team).toMatchObject({ rootID: "ses_a", status: "ready", pageLoading: false, next: "more" })
        if (mode !== "page") await waitFor(() => cursors.length === 3 && !h.store.state().team?.refreshing)
        await h.store.loadMoreTeam()
        expect(cursors).toEqual([undefined, mode === "roster refresh" ? undefined : "more", ...(mode === "page" ? [] : [undefined]), "more"])
        held.resolve(page("ses_abandoned"))
        await abandoned
        h.relay.pushStatus(["ses_barrier"], [])
        await waitFor(() => h.store.state().sessionStatus?.running.has("ses_barrier") === true)
        expect(h.store.state().team?.tasks.map((item) => item.sessionID)).toEqual(["ses_child", "ses_next"])
        expect(h.store.state().team?.next).toBeUndefined()
      } finally { held.resolve("default"); await h.stop() }
    })
  }

  test("loads one bounded direct-child page, filters foreign rows, and pages only on demand", async () => {
    const test = await setup((_operation, _parent, cursor) => ({ ok: true, value: cursor === undefined
      ? { data: [task("ses_child"), task("ses_foreign", "ses_other")], summary: { total: 2, active: 0, running: 0, waiting: 0 }, cursor: { next: "more" } }
      : { data: [task("ses_next")], summary: { total: 2, active: 0, running: 0, waiting: 0 }, cursor: {} } }))
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      expect(test.store.state().team).toMatchObject({ rootID: "ses_a", total: 2, next: "more", tasks: [{ sessionID: "ses_child", parentID: "ses_a", state: "running" }] })
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.list")).toHaveLength(1)
      await test.store.loadMoreTeam()
      expect(test.store.state().team?.tasks.map((item) => item.sessionID)).toEqual(["ses_child", "ses_next"])
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.list").map((request) => request.input?.cursor)).toEqual([undefined, "more"])
    } finally { await test.stop() }
  })

  test("uses a recorded child parent as the team root and reports a failed task read as an error", async () => {
    const test = await setup(() => ({ ok: false, code: "invalid_message", message: "Unknown operation" }), (sessionID) => ({
      session: { id: sessionID, parentID: sessionID === "ses_child" ? "ses_a" : undefined, title: sessionID, time: { created: 1, updated: 1 } },
      messages: [], watermark: { seq: 0 }, sourceEpoch: "epoch_1",
    }))
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_child")
      await waitFor(() => test.store.state().team?.status === "error")
      expect(test.store.state().team?.rootID).toBe("ses_a")
      expect(test.relay.requests.filter((request) => request.operation === "session.subagent.list").map((request) => request.sessionID)).toEqual(["ses_a"])
      expect(test.store.state().teamCues).toEqual([])
    } finally { await test.stop() }
  })

  test("records bounded durable live cues only, never from snapshot hydration or reconnect", async () => {
    let watermark = 0
    const test = await setup(() => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 0, running: 0, waiting: 0 }, cursor: {} } }), () => ({
      session: { id: "ses_a", title: "Root", time: { created: 1, updated: 1 } },
      messages: [{ id: "msg_old", type: "synthetic", text: "Old report", metadata: { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 1 }, time: { created: 1 } }],
      watermark: { seq: watermark }, sourceEpoch: "epoch_1",
    }))
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.status === "ready")
      expect(test.store.state().teamCues).toEqual([])
      const delegated = { id: "evt_delegate", type: "session.tool.success", durable: { aggregateID: "ses_a", seq: 1, version: 1 },
        data: { sessionID: "ses_a", assistantMessageID: "msg_assistant", callID: "call_1", structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false } }
      test.relay.pushEvent("ses_a", delegated)
      test.relay.pushEvent("ses_a", { id: "evt_report", type: "session.synthetic", durable: { aggregateID: "ses_a", seq: 2, version: 1 },
        data: { sessionID: "ses_a", text: "Report", metadata: { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 2 } } })
      await waitFor(() => test.store.state().teamCues.length === 2)
      await waitFor(() => test.relay.requests.filter((request) => request.operation === "session.subagent.list").length >= 2)
      expect(test.store.state().teamCues).toEqual([
        { id: "msg_assistant:call_1:ses_child", kind: "delegated", childID: "ses_child" },
        { id: "evt_report:2:ses_child", kind: "reported", childID: "ses_child", outcome: "completed" },
      ])
      test.relay.pushEvent("ses_a", delegated)
      await Bun.sleep(20)
      expect(test.store.state().teamCues).toHaveLength(2)
      for (let index = 3; index <= 12; index += 1) test.relay.pushEvent("ses_a", {
        id: `evt_${index}`, type: "session.tool.success", durable: { aggregateID: "ses_a", seq: index, version: 1 },
        data: { sessionID: "ses_a", assistantMessageID: "msg_assistant", callID: `call_${index}`,
          structured: { sessionID: `ses_child_${index}`, status: "running" }, content: [], executed: false },
      })
      await waitFor(() => test.store.state().teamCues.at(-1)?.childID === "ses_child_12")
      expect(test.store.state().teamCues).toHaveLength(8)
      expect(test.store.state().teamCues[0]?.childID).toBe("ses_child_5")
      watermark = 12
      test.relay.dropConnections(1006, "")
      await waitFor(() => test.store.state().teamCues.length === 0)
      await waitFor(() => test.store.state().transport.kind === "open", 3_000)
      await waitFor(() => test.store.state().view?.watermark === 12)
      await waitFor(() => test.store.state().team?.status === "ready")
      test.relay.pushEvent("ses_a", delegated)
      await Bun.sleep(20)
      expect(test.store.state().teamCues).toEqual([])
    } finally { await test.stop() }
  })

  test("restartTeamShell confirms the new execution ID, reloads shells, and enforces PID guards on stop and restart", async () => {
    let restarted = false
    const test = await setup(
      () => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }),
      undefined,
      (request) => {
        if (request.operation === "session.team.shell.list") {
          return {
            ok: true,
            value: {
              data: restarted
                ? [
                    { id: "sh_stopped", ownerID: "ses_a", command: "sleep 90", status: "exited", pid: 4100, exit: 0, startedAt: 1, completedAt: 2 },
                    { id: "sh_restarted", ownerID: "ses_a", command: "sleep 90", status: "running", pid: 4200, startedAt: 3 },
                  ]
                : [
                    { id: "sh_stopped", ownerID: "ses_a", command: "sleep 90", status: "exited", pid: 4100, exit: 0, startedAt: 1, completedAt: 2 },
                    { id: "sh_live", ownerID: "ses_a", command: "sleep 90", status: "running", pid: 4300, startedAt: 2 },
                  ],
            },
          }
        }
        if (request.operation === "session.team.shell.control" && request.input?.action === "restart") {
          restarted = true
          return { ok: true, value: { shellID: "sh_restarted" } }
        }
        if (request.operation === "session.team.shell.control" && request.input?.action === "stop") {
          return { ok: true, value: {} }
        }
        return "default"
      },
    )
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.shellStatus === "ready")

      const staleStop = await test.store.killTeamShell("sh_live", 9999)
      expect(staleStop.status).toBe("failed")
      const staleRestart = await test.store.restartTeamShell("sh_stopped", 9999)
      expect(staleRestart.status).toBe("failed")
      expect(test.relay.requests.filter((request) => request.operation === "session.team.shell.control")).toHaveLength(0)

      const okRestart = await test.store.restartTeamShell("sh_stopped", 4100)
      expect(okRestart).toEqual({ status: "ok", message: "", shellID: "sh_restarted" })
      expect(test.store.state().team?.shells.some((shell) => shell.id === "sh_restarted" && shell.status === "running")).toBe(true)

      const okStop = await test.store.killTeamShell("sh_restarted", 4200)
      expect(okStop).toEqual({ status: "ok", message: "" })
      expect(
        test.relay.requests
          .filter((request) => request.operation === "session.team.shell.control")
          .map((request) => request.input),
      ).toEqual([
        { shellID: "sh_stopped", action: "restart" },
        { shellID: "sh_restarted", action: "stop" },
      ])
    } finally {
      await test.stop()
    }
  })

  test("loadTeamControls('shells') refreshes shells only and coalesces overlapping reads without duplicate trailing fetches", async () => {
    const gate = Promise.withResolvers<RelayHandlerOutcome>()
    let shellReads = 0
    const test = await setup(
      () => ({ ok: true, value: { data: [task("ses_child")], summary: { total: 1, active: 1, running: 1, waiting: 0 }, cursor: {} } }),
      undefined,
      (request) => {
        if (request.operation === "session.team.shell.list") {
          shellReads += 1
          if (shellReads === 2) return gate.promise
          return {
            ok: true,
            value: {
              data: [{ id: "sh_live", ownerID: "ses_a", command: "sleep 90", status: "running", pid: 4400, startedAt: 1 }],
            },
          }
        }
        return "default"
      },
    )
    try {
      test.store.watchTeam(true)
      await test.store.selectSession("ses_a")
      await waitFor(() => test.store.state().team?.shellStatus === "ready")
      const economicsBefore = test.relay.requests.filter((request) => request.operation === "session.team.economics").length
      const sideChatsBefore = test.relay.requests.filter((request) => request.operation === "session.side-chat.list").length
      expect(shellReads).toBe(1)

      const first = test.store.loadTeamControls("shells")
      const second = test.store.loadTeamControls("shells")
      await waitFor(() => shellReads === 2)

      gate.resolve({
        ok: true,
        value: {
          data: [{ id: "sh_live", ownerID: "ses_a", command: "sleep 90", status: "exited", pid: 4400, exit: 0, startedAt: 1, completedAt: 2 }],
        },
      })
      await Promise.all([first, second])
      await Bun.sleep(20)
      expect(shellReads).toBe(2)
      expect(test.store.state().team?.shells[0]?.status).toBe("exited")
      expect(test.relay.requests.filter((request) => request.operation === "session.team.economics").length).toBe(economicsBefore)
      expect(test.relay.requests.filter((request) => request.operation === "session.side-chat.list").length).toBe(sideChatsBefore)
    } finally {
      gate.resolve("default")
      await test.stop()
    }
  })

  test("INDEX_NOTICE_SHELL_CHANGED refreshes watched family shells without bumping inventoryRevision and mixed InventoryInvalidated refreshes a post-success change", async () => {
    const clock = createRemoteStoreClock()
    let shells: readonly Record<string, unknown>[] = []
    const h = await setup(
      () => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }),
      undefined,
      (request) => request.operation === "session.team.shell.list" ? { ok: true, value: { data: shells } } : "default",
      clock,
    )
    const shellReads = () => h.relay.requests.filter((request) => request.operation === "session.team.shell.list").length
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shellStatus === "ready")
      await clock.advanceBy(1_000)
      expect(shellReads()).toBe(1)
      const revisionBefore = h.store.state().inventoryRevision ?? 0

      shells = [{ id: "sh_index_live", ownerID: "ses_a", command: "/bin/sleep 30", status: "running", startedAt: 10 }]
      h.transportHandlers.at(-1)!.onIndexNotices?.([{ kind: "INDEX_NOTICE_SHELL_CHANGED", request_id: "sh_index_live" }])
      await waitFor(() => h.store.state().team?.shells.some((shell) => shell.id === "sh_index_live" && shell.status === "running") === true)
      expect(shellReads()).toBe(2)
      expect(h.store.state().inventoryRevision ?? 0).toBe(revisionBefore)

      await clock.advanceBy(250)
      shells = [{ id: "sh_index_live", ownerID: "ses_a", command: "/bin/sleep 30", status: "exited", startedAt: 10, completedAt: 15 }]
      h.relay.pushSessions([])
      await waitFor(() => h.store.state().team?.shells[0]?.status === "exited")
      expect(h.store.state().inventoryRevision ?? 0).toBeGreaterThan(revisionBefore)
      expect(shellReads()).toBe(3)
    } finally {
      await h.stop()
    }
  })

  test("mixed InventoryInvalidated recovers family shells after a failed INDEX_NOTICE_SHELL_CHANGED read within 1000ms", async () => {
    const clock = createRemoteStoreClock()
    let readCount = 0
    let failNext = false
    let shells: readonly Record<string, unknown>[] = []
    const h = await setup(
      () => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }),
      undefined,
      (request) => {
        if (request.operation !== "session.team.shell.list") return "default"
        readCount += 1
        if (failNext) {
          failNext = false
          return { ok: false, code: "internal_error", message: "Shell list unavailable" }
        }
        return { ok: true, value: { data: shells } }
      },
      clock,
    )
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shellStatus === "ready")
      await clock.advanceBy(1_000)
      expect(readCount).toBe(1)
      const revisionBefore = h.store.state().inventoryRevision ?? 0

      failNext = true
      h.transportHandlers.at(-1)!.onIndexNotices?.([{ kind: "INDEX_NOTICE_SHELL_CHANGED", request_id: "sh_recover" }])
      await waitFor(() => h.store.state().team?.shellStatus === "error")
      expect(readCount).toBe(2)
      expect(h.store.state().inventoryRevision ?? 0).toBe(revisionBefore)

      await clock.advanceBy(250)
      shells = [{ id: "sh_recover", ownerID: "ses_a", command: "/bin/sleep 20", status: "running", startedAt: 12 }]
      h.relay.pushSessions([])
      await waitFor(() => h.store.state().team?.shellStatus === "ready" && h.store.state().team?.shells[0]?.id === "sh_recover")
      expect(readCount).toBe(3)
    } finally {
      await h.stop()
    }
  })

  test("an in-flight shell refresh coalesces mixed INDEX_NOTICE_SHELL_CHANGED and InventoryInvalidated bursts into one bounded trailing read with final state", async () => {
    const clock = createRemoteStoreClock()
    const gate = Promise.withResolvers<RelayHandlerOutcome>()
    let readCount = 0
    let shells: readonly Record<string, unknown>[] = []
    const h = await setup(
      () => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }),
      undefined,
      (request) => {
        if (request.operation !== "session.team.shell.list") return "default"
        readCount += 1
        if (readCount === 2) return gate.promise
        return { ok: true, value: { data: shells } }
      },
      clock,
    )
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shellStatus === "ready")
      await clock.advanceBy(1_000)
      expect(readCount).toBe(1)
      const revisionBefore = h.store.state().inventoryRevision ?? 0

      const handlers = h.transportHandlers.at(-1)!
      handlers.onIndexNotices?.([{ kind: "INDEX_NOTICE_SHELL_CHANGED", request_id: "sh_burst" }])
      await waitFor(() => readCount === 2)

      shells = [
        { id: "sh_burst", ownerID: "ses_a", command: "sleep 8", status: "exited", startedAt: 10, completedAt: 30 },
        { id: "sh_burst_2", ownerID: "ses_a", command: "sleep 9", status: "running", startedAt: 31 },
      ]
      handlers.onIndexNotices?.([{ kind: "INDEX_NOTICE_SHELL_CHANGED", request_id: "sh_burst" }])
      handlers.onIndexNotices?.([{ kind: "INDEX_NOTICE_SHELL_CHANGED", root_session_id: "ses_a", session_id: "ses_a" }])
      await clock.advanceBy(250)
      h.relay.pushSessions([])
      await waitFor(() => (h.store.state().inventoryRevision ?? 0) > revisionBefore)
      expect(readCount).toBe(2)

      gate.resolve({
        ok: true,
        value: {
          data: [{ id: "sh_burst", ownerID: "ses_a", command: "sleep 8", status: "running", startedAt: 10 }],
        },
      })
      await waitFor(() =>
        h.store.state().team?.shells.some((shell) => shell.id === "sh_burst_2" && shell.status === "running") === true &&
        h.store.state().team?.shells.some((shell) => shell.id === "sh_burst" && shell.status === "exited") === true,
      )
      await Bun.sleep(20)
      expect(readCount).toBe(3)
    } finally {
      gate.resolve("default")
      await h.stop()
    }
  })

  test("INDEX_NOTICE_SHELL_CHANGED ignores stale sessions without interfering with active family refreshes", async () => {
    const clock = createRemoteStoreClock()
    let shellsForB: readonly Record<string, unknown>[] = []
    const h = await setup(
      () => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }),
      undefined,
      (request) => request.operation === "session.team.shell.list"
        ? { ok: true, value: { data: request.sessionID === "ses_b" ? shellsForB : [] } }
        : "default",
      clock,
    )
    const shellReads = () => h.relay.requests.filter((request) => request.operation === "session.team.shell.list").length
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.rootID === "ses_a" && h.store.state().team?.shellStatus === "ready")
      await h.store.selectSession("ses_b")
      await waitFor(() => h.store.state().team?.rootID === "ses_b" && h.store.state().team?.shellStatus === "ready")
      await clock.advanceBy(1_000)
      const readsBefore = shellReads()

      const handlers = h.transportHandlers.at(-1)!
      handlers.onIndexNotices?.([
        { kind: "INDEX_NOTICE_SHELL_CHANGED", root_session_id: "ses_a", session_id: "ses_a" },
        { kind: "INDEX_NOTICE_SHELL_CHANGED", session_id: "ses_a" },
        { kind: "INDEX_NOTICE_SHELL_CHANGED", root_session_id: "ses_other", session_id: "ses_b" },
      ])
      await Bun.sleep(20)
      expect(shellReads()).toBe(readsBefore)

      shellsForB = [{ id: "sh_b_live", ownerID: "ses_b", command: "/bin/sleep 30", status: "running", startedAt: 20 }]
      h.relay.pushSessions([])
      await waitFor(() => h.store.state().team?.shells.some((shell) => shell.id === "sh_b_live") === true)
      expect(shellReads()).toBe(readsBefore + 1)

      shellsForB = [{ id: "sh_b_live", ownerID: "ses_b", command: "/bin/sleep 30", status: "exited", startedAt: 20, completedAt: 25 }]
      handlers.onIndexNotices?.([{ kind: "INDEX_NOTICE_SHELL_CHANGED", root_session_id: "ses_b", session_id: "ses_child_b" }])
      await waitFor(() => h.store.state().team?.shells[0]?.status === "exited")
      expect(shellReads()).toBe(readsBefore + 2)
    } finally {
      await h.stop()
    }
  })

  test("legacy InventoryInvalidated-only delivery refreshes family shells across consecutive changes without index notices", async () => {
    const clock = createRemoteStoreClock()
    let shells: readonly Record<string, unknown>[] = []
    const h = await setup(
      () => ({ ok: true, value: { data: [], summary: { total: 0, active: 0, running: 0, waiting: 0 }, cursor: {} } }),
      undefined,
      (request) => request.operation === "session.team.shell.list" ? { ok: true, value: { data: shells } } : "default",
      clock,
    )
    const shellReads = () => h.relay.requests.filter((request) => request.operation === "session.team.shell.list").length
    try {
      h.store.watchTeam(true)
      await h.store.selectSession("ses_a")
      await waitFor(() => h.store.state().team?.shellStatus === "ready")
      await clock.advanceBy(1_000)
      expect(shellReads()).toBe(1)

      shells = [{ id: "sh_legacy", ownerID: "ses_a", command: "/bin/sleep 30", status: "running", startedAt: 20 }]
      h.relay.pushSessions([])
      await waitFor(() => h.store.state().team?.shells[0]?.id === "sh_legacy" && h.store.state().team?.shells[0]?.status === "running")
      expect(shellReads()).toBe(2)

      await clock.advanceBy(1_000)
      shells = [{ id: "sh_legacy", ownerID: "ses_a", command: "/bin/sleep 30", status: "exited", startedAt: 20, completedAt: 40 }]
      h.relay.pushSessions([])
      await waitFor(() => h.store.state().team?.shells[0]?.status === "exited")
      expect(shellReads()).toBe(3)
    } finally {
      await h.stop()
    }
  })
})
