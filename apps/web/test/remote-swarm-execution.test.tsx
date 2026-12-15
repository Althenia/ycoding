import { afterAll, beforeAll, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { renderToString } from "solid-js/web"
import { swarmExecution, swarmLedgerKey, type SwarmLedger } from "../src/remote/coordination"
import { RemoteProvider } from "../src/remote/context"
import { createRemoteHttp } from "../src/remote/http"
import { createRemoteQueries, remoteKeys } from "../src/remote/queries"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteTransport, type RemoteTransportHandlers } from "../src/remote/transport"
import { createSwarmExecution } from "../src/remote/ui/team-children"
import { SwarmPane, type SwarmPaneView } from "../src/remote/ui/swarm-pane"
import { emptySwarmExecution, followAdvance, followPause, followResume, swarmDrillTarget, swarmFollowStart } from "../src/remote/ui/team-model"
import { startRelayDouble, waitFor } from "./relay-double"

type ExpectedNode = { readonly id: string; readonly title: string; readonly role: string; readonly state: string; readonly children?: readonly ExpectedNode[] }
type Fixture = {
  readonly events: readonly { readonly id: string; readonly type: string; readonly data: Record<string, unknown> }[]
  readonly expected: {
    readonly masterID: string
    readonly hierarchy: ExpectedNode
    readonly counts: Readonly<Record<string, number>>
    readonly statusRow: { readonly active: number; readonly waiting: number; readonly blocked: number; readonly text: string }
    readonly feed: readonly { readonly eventID: string; readonly type: string; readonly label: string; readonly sessionID: string; readonly summary: string }[]
    readonly graph: { readonly nodes: readonly { readonly id: string; readonly title: string; readonly role: string; readonly state: string }[]; readonly edges: readonly { readonly from: string; readonly to: string }[] }
    readonly blocked: readonly { readonly id: string; readonly parentID: string; readonly agent: string; readonly reason: string; readonly message: string; readonly running: false }[]
  }
}

const fixture: Fixture = JSON.parse(readFileSync(new URL("./swarm-execution.json", import.meta.url), "utf8"))
const { expected } = fixture
const flatten = (node: ExpectedNode, depth = 0): readonly { readonly node: ExpectedNode; readonly depth: number }[] =>
  [{ node, depth }, ...(node.children ?? []).flatMap((child) => flatten(child, depth + 1))]
const hierarchy = flatten(expected.hierarchy)
const blocked = expected.blocked[0]!

let relay: Awaited<ReturnType<typeof startRelayDouble>>
let handlers: RemoteTransportHandlers | undefined
let store: ReturnType<typeof createRemoteStore>

const deliver = (events: Fixture["events"]) => {
  for (const event of events) handlers!.onEvents!(typeof event.data.sessionID === "string" ? event.data.sessionID : expected.masterID, [event])
}

beforeAll(async () => {
  relay = await startRelayDouble({ handler: (request) => {
    if (request.operation !== "coordination.board") return "default"
    if (request.input?.groupID !== "cgrp_snapshot") return { ok: false, code: "not_found", message: "Unexpected Project in Board refresh" }
    return { ok: true, value: { data: { groupID: "cgrp_snapshot", nodes: [{ sessionID: expected.masterID, role: "master", title: "Master", state: "running" }], tasks: [], handoffs: [], reviews: [] } } }
  } })
  store = createRemoteStore({
    http: createRemoteHttp({ baseURL: relay.httpURL }),
    createTransport: (deviceID, created, fence) => { handlers = created; return createRemoteTransport({ url: relay.wsURL(deviceID), handlers: created, ...fence }) },
    batchMs: 1,
  })
  await store.load()
  await waitFor(() => store.state().sessions.length > 0 && handlers !== undefined)
  deliver(fixture.events)
})

afterAll(async () => {
  store.dispose()
  await relay.stop()
})

function render(view: SwarmPaneView, selectedEventID?: string): string {
  const session = { store: { ...store, load: async () => {} }, queries: createRemoteQueries(store.link, store.queryClient) }
  const Pane = () => {
    const swarm = createSwarmExecution(() => expected.masterID)
    return <SwarmPane execution={() => swarm.execution() ?? emptySwarmExecution} initialView={view} selectedEventID={selectedEventID === undefined ? undefined : () => selectedEventID} onOpenSession={() => {}} onOpenEvent={() => {}} />
  }
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  try { return renderToString(() => <RemoteProvider session={session}><Pane /></RemoteProvider>) }
  finally {
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

const attributes = (tag: string) => Object.fromEntries([...tag.matchAll(/([a-z-]+)="([^"]*)"/g)].map((match) => [match[1]!, match[2]!]))
const section = (html: string, label: string) => { const start = html.indexOf(`aria-label="${label}"`); return html.slice(start, html.indexOf("</section>", start)) }
const items = (html: string) => [...html.matchAll(/<li ([^>]*data-focus-id="[^"]+"[^>]*)>/g)].map((match) => attributes(match[1]!))
const execution = () => swarmExecution(store.queryClient.getQueryData<SwarmLedger>(swarmLedgerKey({ deviceID: store.state().activeDeviceID!, generation: store.state().generation }))!, expected.masterID)!

test("the Swarm monitor starts from the current Project Board snapshot", () => {
  const scope = { deviceID: store.state().activeDeviceID!, generation: store.state().generation }
  store.queryClient.setQueryData(remoteKeys.swarmBoard(scope, expected.masterID, "cgrp_snapshot"), {
    groupID: "cgrp_snapshot", nodes: [
      { sessionID: expected.masterID, role: "master", title: "Master", state: "running" },
      { sessionID: "ses_snapshot_supervisor", parentSessionID: expected.masterID, role: "supervisor", title: "Snapshot supervisor", state: "supervising" },
      { sessionID: "ses_snapshot_member", parentSessionID: "ses_snapshot_supervisor", role: "member", title: "Snapshot member", state: "idle" },
    ], tasks: [], handoffs: [], reviews: [],
  })
  const session = { store: { ...store, load: async () => {} }, queries: createRemoteQueries(store.link, store.queryClient) }
  const Pane = () => {
    const swarm = createSwarmExecution(() => expected.masterID, () => ({ id: "cgrp_snapshot", master: { sessionID: expected.masterID } }))
    return <SwarmPane execution={() => swarm.execution() ?? emptySwarmExecution} initialView="members" onOpenSession={() => {}} onOpenEvent={() => {}} />
  }
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  try {
    const html = renderToString(() => <RemoteProvider session={session}><Pane /></RemoteProvider>)
    expect(html).toContain("Snapshot supervisor")
    expect(html).toContain("Snapshot member")
    expect(html.indexOf("Snapshot supervisor")).toBeLessThan(html.indexOf("Snapshot member"))
  } finally {
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
})

test("every view shows the compact status row from the recorded events", () => {
  for (const view of ["board", "members", "graph"] as const) {
    const html = render(view)
    expect(html).toContain(expected.statusRow.text)
    expect(html).toContain(`data-active="${expected.statusRow.active}" data-waiting="${expected.statusRow.waiting}" data-blocked="${expected.statusRow.blocked}"`)
  }
})

test("Board groups the hierarchy into state columns with the blocked request apart from running children", () => {
  const html = render("board")
  const columns = Object.fromEntries(["Active", "Waiting", "Blocked", "Failed", "Idle", "Finished"].map((label) => [label, items(section(html, `${label} column`))]))
  const byState = (state: string) => hierarchy.filter(({ node }) => node.state === state).map(({ node }) => node.id)
  expect(columns.Active!.map((item) => item["data-focus-id"])).toEqual(["ses_swarm_master", "ses_swarm_api", "ses_swarm_tests", "ses_swarm_web"])
  expect(columns.Active).toHaveLength(expected.counts.running!)
  expect(columns.Waiting!.map((item) => item["data-focus-id"])).toEqual(byState("waiting"))
  expect(columns.Failed!.map((item) => item["data-focus-id"])).toEqual(byState("failed"))
  expect(columns.Finished!.map((item) => item["data-focus-id"])).toEqual(byState("completed"))
  expect(columns.Idle).toEqual([])
  expect(columns.Blocked!.map((item) => item["data-focus-id"])).toEqual([blocked.id])
  expect(columns.Blocked![0]).toMatchObject({ "data-state": "blocked", "data-role": "subagent" })
  expect(columns.Active!.some((item) => item["data-focus-id"] === blocked.id)).toBe(false)
  const card = section(html, "Blocked column")
  expect(card).toContain("Blocked: Concurrency ceiling reached")
  expect(card).toContain(blocked.message)
  expect(card).not.toContain("Open session")
  expect(section(html, "Active column")).toContain("Open session Run focused tests")
})

test("Members lists the recorded hierarchy depth first with each session's state and latest activity", () => {
  const html = render("members")
  const rows = items(html)
  expect(rows.map((row) => [row["data-focus-id"], row["data-state"], row["data-role"]])).toEqual(hierarchy.map(({ node }) => [node.id, node.state, node.role]))
  expect(rows.map((row) => Number(/--swarm-depth:(\d+)/.exec(row.style ?? "")?.[1]))).toEqual(hierarchy.map(({ depth }) => depth))
  for (const { node } of hierarchy) {
    const latest = node.id === blocked.id ? expected.feed.find((entry) => entry.eventID === blocked.id) : expected.feed.filter((entry) => entry.sessionID === node.id).at(-1)
    expect(html).toContain(`aria-label="Event details: ${latest!.summary}"`)
  }
  expect(html).toContain("Blocked: Concurrency ceiling reached")
})

test("Graph draws every hierarchy node with its state and one edge per parent-to-child link", () => {
  const html = render("graph")
  const nodes = [...html.matchAll(/<button type="button" class="swarm-pane__node"([^>]*)>/g)].map((match) => attributes(match[1]!))
  expect(nodes.map((node) => [node["data-focus-id"], node["data-state"]])).toEqual(expected.graph.nodes.map((node) => [node.id, node.state]))
  expect(nodes.find((node) => node["data-focus-id"] === blocked.id)?.["aria-label"]).toBe("Event details security-reviewer, blocked")
  expect(nodes.find((node) => node["data-focus-id"] === "ses_swarm_tests")?.["aria-label"]).toBe("Open session Run focused tests, running")
  const edges = [...html.matchAll(/<path d="[^"]*"([^>]*)>/g)].map((match) => attributes(match[1]!)).map((edge) => ({ from: edge["data-from"], to: edge["data-to"] }))
  expect(edges).toEqual([...expected.graph.edges])
})

test("the live feed lists the recorded events latest first and a selected event shows its details", () => {
  const html = render("board")
  const feed = [...section(html, "Live feed").matchAll(/<li data-event-id="([^"]+)"/g)].map((match) => match[1])
  expect(feed).toEqual(expected.feed.map((entry) => entry.eventID).toReversed().slice(0, 30))
  const entry = expected.feed.find((item) => item.eventID === blocked.id)!
  const details = section(render("board", blocked.id), "Event details").replaceAll("&quot;", '"')
  for (const text of [entry.eventID, entry.type, entry.label, entry.summary, "Web lane", "Open session Web lane"]) expect(details).toContain(text)
  expect(details).toContain('"reason": "concurrency-ceiling"')
})

test("a blocked request drills into its event and every other session drills into the session", () => {
  const model = execution()
  expect(model.feed.map((entry) => ({ eventID: entry.eventID, type: entry.type, label: entry.label, sessionID: entry.sessionID, summary: entry.summary }))).toEqual([...expected.feed])
  for (const member of model.members) expect(swarmDrillTarget(member)).toEqual({ kind: "session", id: member.id })
  expect(swarmDrillTarget({ id: blocked.id, state: "blocked" })).toEqual({ kind: "event", id: blocked.id })
})

test("live follow moves focus to new pushed activity while following and holds it while paused", () => {
  let state = followAdvance(swarmFollowStart, execution().feed)
  expect(state).toMatchObject({ following: true, focusID: blocked.id, seenEventID: blocked.id })
  const push = (id: string, sessionID: string) => deliver([{ id, type: "permission.asked", data: { id: `per_${id}`, sessionID, action: "edit", resources: ["a"] } }])
  push("evt_swarm_live_1", "ses_swarm_api")
  state = followAdvance(state, execution().feed)
  expect(execution().feed.at(-1)).toMatchObject({ eventID: "evt_swarm_live_1", sessionID: "ses_swarm_api" })
  expect(state).toMatchObject({ following: true, focusID: "ses_swarm_api", seenEventID: "evt_swarm_live_1" })
  expect(execution().members.find((member) => member.id === "ses_swarm_api")?.state).toBe("waiting")

  state = followPause(state)
  push("evt_swarm_live_2", "ses_swarm_docs")
  state = followAdvance(state, execution().feed)
  expect(state).toEqual({ following: false, focusID: "ses_swarm_api", seenEventID: "evt_swarm_live_2" })

  state = followResume(state, execution().feed)
  expect(state).toEqual({ following: true, focusID: "ses_swarm_docs", seenEventID: "evt_swarm_live_2" })
  expect(render("board")).toContain("3 active · 2 waiting · 1 blocked")
})

test("reconnect invalidates the event projection and Project Board without wiping cached data", () => {
  const scope = { deviceID: store.state().activeDeviceID!, generation: store.state().generation }
  const ledger = swarmLedgerKey(scope)
  const board = remoteKeys.swarmBoard(scope, expected.masterID, "cgrp_snapshot")
  const before = store.queryClient.getQueryData<SwarmLedger>(ledger)
  expect(before).toBeDefined()
  expect(store.queryClient.getQueryData(board)).toBeDefined()
  handlers!.onReconnect!()
  expect(store.queryClient.getQueryData<SwarmLedger>(ledger)).toBe(before)
  expect(store.queryClient.getQueryState(ledger)?.isInvalidated).toBe(true)
  expect(store.queryClient.getQueryState(board)?.isInvalidated).toBe(true)
})

test("a pushed Project change invalidates the Projects overview once per push", async () => {
  const scope = { deviceID: store.state().activeDeviceID!, generation: store.state().generation }
  const key = remoteKeys.coordination(scope)
  const overview = { status: "ready", groups: [], central: undefined }
  const invalidations: unknown[] = []
  const invalidate = store.queryClient.invalidateQueries.bind(store.queryClient)
  store.queryClient.invalidateQueries = ((filters, options) => {
    if (JSON.stringify(filters?.queryKey) === JSON.stringify(key)) invalidations.push(filters)
    return invalidate(filters, options)
  }) as typeof store.queryClient.invalidateQueries
  try {
    store.queryClient.setQueryData(key, overview)
    handlers!.onEvents!(expected.masterID, [{ id: "evt_project_push", type: "coordination.updated", data: { groupID: "cgrp_snapshot", sessionID: expected.masterID, revision: 9 } }])
    expect(invalidations).toHaveLength(1)
    expect(store.queryClient.getQueryState(key)?.isInvalidated).toBe(true)

    store.queryClient.setQueryData(key, overview)
    handlers!.onSessions!()
    expect(invalidations).toHaveLength(2)
    expect(store.queryClient.getQueryState(key)?.isInvalidated).toBe(true)

    store.queryClient.setQueryData(key, overview)
    handlers!.onEvents!(expected.masterID, [{ id: "evt_unrelated", type: "session.idle", data: { sessionID: expected.masterID } }])
    expect(invalidations).toHaveLength(2)
    expect(store.queryClient.getQueryState(key)?.isInvalidated).toBe(false)
  } finally {
    store.queryClient.invalidateQueries = invalidate
  }
})

test("Project Home publications revalidate for live decisions and reconnect, not text deltas", async () => {
  const homeRelay = await startRelayDouble({})
  let homeHandlers: RemoteTransportHandlers | undefined
  const home = createRemoteStore({
    http: createRemoteHttp({ baseURL: homeRelay.httpURL }),
    createTransport: (deviceID, created, fence) => { homeHandlers = created; return createRemoteTransport({ url: homeRelay.wsURL(deviceID), handlers: created, ...fence }) },
    batchMs: 1,
  })
  try {
    await home.load()
    await waitFor(() => home.state().sessions.length > 0 && homeHandlers !== undefined)
    const scope = { deviceID: home.state().activeDeviceID!, generation: home.state().generation }
    const target = { id: "cgrp_snapshot", master: { sessionID: expected.masterID }, revision: 9, active: true }
    const key = remoteKeys.projectContinuity(scope, target)
    const otherKey = remoteKeys.projectContinuity({ ...scope, generation: scope.generation + 1 }, target)
    const publication = { groupID: target.id, masterSessionID: expected.masterID, groupRevision: 9, active: true, changed: true, truncated: false, revision: "publication-9", outcomes: [], workers: [], decisions: [] }
    home.queryClient.setQueryData(key, publication)
    home.queryClient.setQueryData(otherKey, publication)
    homeHandlers!.onEvents!(expected.masterID, [{ type: "session.text.delta", data: { assistantMessageID: "msg_home", ordinal: 0, delta: "Still working" } }])
    await Promise.resolve()
    expect(home.queryClient.getQueryState(key)?.isInvalidated).toBe(false)
    for (const type of ["form.replied", "coordination.updated"]) {
      homeHandlers!.onEvents!(expected.masterID, [{ type, data: { groupID: target.id, sessionID: expected.masterID, revision: 9 } }])
      await waitFor(() => home.queryClient.getQueryState(key)?.isInvalidated === true)
      expect(home.queryClient.getQueryData<typeof publication>(key)).toBe(publication)
      expect(home.queryClient.getQueryState(otherKey)?.isInvalidated).toBe(false)
      home.queryClient.setQueryData(key, publication)
    }
    homeHandlers!.onReconnect!()
    expect(home.queryClient.getQueryState(key)?.isInvalidated).toBe(true)
    expect(home.queryClient.getQueryState(otherKey)?.isInvalidated).toBe(false)
  } finally {
    home.dispose()
    await homeRelay.stop()
  }
})
