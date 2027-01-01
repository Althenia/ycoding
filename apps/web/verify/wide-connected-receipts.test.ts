import { expect, test } from "bun:test"
import { strict } from "node:assert"
import { SCREEN_LIST } from "../src/remote/ui/screen-index-model"
import { supersededPages } from "./connected-inventory"
import { waitForReplies } from "./wide-connected-actions"
import { destination, verifyFrame, verifyLanding, verifyNetwork, verifyPinView, verifyRead, verifyRecovery, verifyScreenReads, verifyVisit } from "./wide-connected-evidence"

const scope = { sessionID: "ses_selected", workspaceID: "wsp_local", deviceID: "dev_disposable" }
const request = { event: "request", generation: 2, operation: "session.snapshot", request: "snapshot", scope: "session", sessionID: scope.sessionID }
const result = { event: "result", generation: 2, operation: request.operation, request: request.request, outcome: "success", settlement: "COMPLETED" }
const snapshot = [request, result]

test("every wide entry has a rendered target independent of the directory, hash and review label", () => {
  expect(SCREEN_LIST).toHaveLength(135)
  for (const row of SCREEN_LIST) {
    const selector = destination(row.number)
    expect(selector.length).toBeGreaterThan(0)
    expect(selector).not.toMatch(/checkBar|directory|jump-to|\.app$|^body$/)
  }
  for (const id of [0, 136, 2.5, Number.NaN]) expect(() => destination(id)).toThrow()
  expect(new Set([21, 22, 97, 98].map(destination)).size).toBe(4)
  expect(new Set(Array.from({ length: 13 }, (_, i) => destination(117 + i))).size).toBe(13)
})

test("a review label, invisible delivery, wrong theme or changed Session is not a destination receipt", () => {
  const entry = SCREEN_LIST[72]!
  const rendered = {
    path: "/remote/session", hash: "#screen/73", review: "Manage session", events: [73], phone: false,
    target: true, targetOnScreen: true, busy: [], managed: scope.sessionID, deviceID: scope.deviceID, sessionID: scope.sessionID, overflow: 0, strip: [0, 890, 1363, 46],
    theme: "dark", viewport: [1363, 936, 1], errors: [], scoped: true, directory: false,
  }
  const check = (change: Record<string, unknown>) => verifyFrame(entry, scope, { ...rendered, ...change }, [1363, 936])
  expect(() => check({})).not.toThrow()
  for (const delta of [
    { hash: "#screen/72" }, { path: "/remote/invite" }, { target: false }, { targetOnScreen: false }, { targetOnScreen: undefined }, { busy: ["loading"] },
    { review: "New chat location" }, { events: [] }, { events: [73, 73] }, { events: [72] }, { scoped: false },
    { phone: true }, { directory: true }, { deviceID: "dev_other" }, { sessionID: null }, { managed: "ses_other" }, { errors: ["uncaught"] },
    { viewport: [1363, 936, 2] }, { overflow: 1 }, { strip: [0, 891, 1363, 46] }, { theme: "light" },
  ]) expect(() => check(delta)).toThrow()
})

test("success must follow the latest request in the same generation and scope, never a nearby success", () => {
  const check = (trace: Record<string, unknown>[]) => verifyRead(trace, request.operation, scope.sessionID)
  expect(() => check(snapshot)).not.toThrow()
  for (const rows of [[], [request], [result, request], [request, { ...result, outcome: "error" }],
    [request, { ...result, generation: 1 }], [request, { ...result, operation: "session.list" }],
    [{ ...request, sessionID: "ses_other" }, result], [...snapshot, { ...request, request: "new" }],
    [request, { ...result, request: "unknown" }], [...snapshot, result]]) expect(() => check(rows)).toThrow()
})

test("directory reads cannot refresh providers, change telemetry, grant access, start a job, or touch a sibling", () => {
  const check = (...rows: Record<string, unknown>[]) => verifyNetwork(scope, rows)
  expect(() => check(...snapshot, { event: "http", method: "GET" })).not.toThrow()
  for (const operation of ["unknown", "session.prompt", "session.pin", "session.remove", "meeting.start", "telemetry.consent.set", "session.interaction.control"]) {
    expect(() => check({ ...request, operation })).toThrow()
  }
  for (const row of [
    { ...request, sessionID: "ses_else" }, { ...request, scope: "machine" },
    { ...request, operation: "usage.dashboard", scope: "machine", refresh: true },
    { ...request, operation: "catalog.get", scope: "workspace", workspaceID: "wsp_other" },
    { event: "open", deviceID: "dev_other" }, { event: "http", method: "POST" }, { event: "fact", kind: "session.input.admitted" },
  ]) expect(() => check(row)).toThrow()
})

test("a success without completed settlement or with reused request identity cannot certify a read", () => {
  const check = (trace: Record<string, unknown>[]) => verifyRead(trace, request.operation, scope.sessionID)
  expect(() => check(snapshot)).not.toThrow()
  for (const change of [{ settlement: undefined }, { settlement: "ACCEPTED" }]) {
    expect(() => check([request, { ...result, ...change }])).toThrow()
  }
  expect(() => check([request, request, result])).toThrow()
  expect(() => check([{ ...request, operation: "session.get" }, ...snapshot])).toThrow()
  expect(() => check([{ ...request, generation: 1 }, { ...result, generation: 1 }, ...snapshot])).not.toThrow()
})

test("wide inspection cannot refresh a quota or accept a stale, missing or refused write result", () => {
  const quota = { ...request, operation: "providerUsage.list", scope: "machine", sessionID: undefined, refresh: false }
  const pin = { ...request, operation: "session.pin" }
  const confirmation = { ...result, operation: pin.operation }
  const check = (rows: Record<string, unknown>[]) => verifyNetwork(scope, rows, [pin.operation])
  expect(() => verifyNetwork(scope, [quota])).not.toThrow()
  expect(() => verifyNetwork(scope, [{ ...quota, refresh: true }])).toThrow()
  expect(() => check([pin, confirmation])).not.toThrow()
  for (const change of [{ outcome: "error" }, { generation: 1 }, { request: "stale" }, { settlement: "ACCEPTED" }]) {
    expect(() => check([pin, { ...confirmation, ...change }])).toThrow()
  }
  for (const trace of [[pin], [confirmation, pin], [pin, confirmation, confirmation], [pin, confirmation, pin], [{ ...pin, sessionID: "other" }, confirmation]]) {
    expect(() => check(trace)).toThrow()
  }
})


test("an unrelated inventory reply must not replace the Session-bearing Location", () => {
  const inventory = { ...request, operation: "workspace.list", scope: "machine", request: "w", sessionsOnly: true }
  const confirmed = { ...result, operation: inventory.operation, request: "w", workspaces: [{ id: scope.workspaceID, local: true }] }
  const extras = [{ ...inventory, sessionsOnly: false, request: "all" }, { ...confirmed, request: "all", workspaces: [] }]
  const selected = (trace: Record<string, unknown>[]) => verifyRead(trace, inventory.operation, undefined, row => row.sessionsOnly === true)
  expect(selected([inventory, confirmed, ...extras])).toEqual(confirmed)
  expect(() => selected(extras)).toThrow()
  expect(() => selected([inventory, confirmed, { ...inventory, request: "late" }, ...extras])).toThrow()
})

test("undecided telemetry is a real #117 prerequisite; an unavailable or mismatched report cannot stand in", () => {
  const entry = SCREEN_LIST[116]!
  const frame = { path: "/remote/usage", hash: "#screen/117", review: entry.name, events: [117], phone: false,
    target: true, targetOnScreen: true, busy: [], deviceID: scope.deviceID, sessionID: null, overflow: 0, strip: [0, 770, 950, 46],
    theme: "dark", viewport: [950, 816, 1], errors: [], scoped: true, directory: false, heading: entry.name,
    collection: "Collection undecided", featureBeforeMore: true, publication: "2026-11-06T05:15:21.555Z" }
  const check = (change: Record<string, unknown>) => verifyFrame(entry, scope, { ...frame, ...change }, [950, 816])
  expect(() => check({})).not.toThrow()
  for (const fields of [{ collection: "Collection on" }, { collection: "Collection off" }, { collection: undefined },
    { publication: "unknown" }, { publication: undefined }, { featureBeforeMore: false }]) expect(() => check(fields)).toThrow()
})

test("remote inspection cannot invoke cue.profile or removed-agents operations via a local role", () => {
  for (const operation of ["cue.profile", "session.subagent.removeFinished"]) {
    expect(() => verifyNetwork(scope, [{ ...request, operation }, { ...result, operation }], [operation])).toThrow()
  }
})


test("an explicit write list is not authority for arbitrary commands, replay or writes across generations", () => {
  const pin = { ...request, operation: "session.pin" }
  const ack = { ...result, operation: pin.operation }
  const unpin = { ...pin, request: "undo", operation: "session.unpin" }
  const undo = { ...ack, request: "undo", operation: unpin.operation }
  const trace = [pin, ack, unpin, undo]
  const check = (rows: Record<string, unknown>[]) => verifyNetwork(scope, rows, [pin.operation, unpin.operation])
  expect(() => check(trace)).not.toThrow()
  for (const rows of [[pin,unpin,ack,undo], [pin,ack,{...unpin,generation:3},{...undo,generation:3}],
    [{ ...pin,generation:0 },{ ...ack,generation:0 },unpin,undo]]) expect(() => check(rows)).toThrow()
  for (const operation of ["session.interrupt", "session.prompt", "session.remove", "session.archive", "session.switchModel"]) {
    expect(() => verifyNetwork(scope, [{ ...request, operation }, { ...result, operation }], [operation])).toThrow()
  }
  expect(() => verifyNetwork(scope,[pin,ack,{...pin,request:"dup"},{...ack,request:"dup"}],[pin.operation,pin.operation])).toThrow()
})

test("a visible heading cannot stand in for missing domain reads or filesystem listings without files", () => {
  const listed = { ...request, operation:"fs.browse", scope:"machine",sessionID:undefined,includeFiles:true }
  const ok = { ...result, operation:listed.operation }
  expect(() => verifyScreenReads(96,scope,[listed,ok])).not.toThrow()
  expect(() => verifyScreenReads(96,scope,[{ ...listed, includeFiles:false },ok])).toThrow()
  for (const id of [6,7,8,14,15,16,17,23,28,35,40,41,50,55,57,60,61,62,76,95,96,101,102,104,107,108,110,111,115,116,117,128]) {
    expect(() => verifyScreenReads(id,scope,snapshot)).toThrow()
  }
  expect(() => verifyScreenReads(115,scope,[{ ...request, operation:"session.interaction.capabilities" }, { ...result, operation:"session.interaction.capabilities", outcome:"error" }])).toThrow()
  expect(destination(15)).toContain("focus-context-group-tools")
  expect(destination(116)).not.toContain(".conversation-pane")
})

test("entry proof needs trusted input, a rendered frame, and no page or network fault", () => {
  const motion = { frames: [[32,20,30,90,70,1,"none","none"]], input: [[2,"pointerdown","SPAN",true],[5,"click","SPAN",true]], errors: [] }
  expect(() => verifyVisit(motion,[])).not.toThrow()
  for (const field of [{frames:[]},{input:[]},{errors:["uncaught"]},{input:[[2,"pointerdown","SPAN",true],[5,"click","SPAN",false]]},
    {input:[[1,"click","SPAN",true],[2,"click","SPAN",true]]},{frames:[[32,20,30,0,0,1,"none","none"]]}, {frames:[[1,20,30,90,70,1,"none","none"]]}]) {
    expect(() => verifyVisit({...motion,...field},[])).toThrow()
  }
  expect(() => verifyVisit(motion,["/app.js: ERR_ABORTED"])).toThrow()
})

for (const [id, reason, action] of [[79, "No tool calls", "Session library"], [116, "No active target", "Mac setup"]] as const) {
  test(`empty Session #${id} needs an explanation and a reachable recovery, never a generic alert or another page`, () => {
    const entry = SCREEN_LIST[id - 1]!
    const frame = {
      path: "/remote/session", hash: `#screen/${id}`, review: entry.name, events: [id], phone: false,
      target: true, targetOnScreen: true, busy: [], deviceID: scope.deviceID, sessionID: scope.sessionID, overflow: 0, strip: [0, 890, 1363, 46],
      theme: "dark", viewport: [1363, 936, 1], errors: [], scoped: true, directory: false,
      heading: entry.name, prerequisite: reason, controls: [{ label: action, hit: true, disabled: false, inView: true, inPage: true }],
    }
    const check = (change: Record<string, unknown>) => verifyFrame(entry, scope, { ...frame, ...change }, [1363, 936])
    expect(() => check({})).not.toThrow()
    for (const delta of [{ heading: "Session library" }, { prerequisite: "History unavailable" }, { controls: [] },
      { controls: [{ label: action, hit: true, disabled: false, inView: true, inPage: false }] },
      { controls: [{ label: action, hit: false, disabled: false, inView: true, inPage: true }] },
      { controls: [{ label: action, hit: true, disabled: true, inView: true, inPage: true }] },
      { controls: [{ label: action, hit: true, disabled: false, inView: false, inPage: true }] }]) expect(() => check(delta)).toThrow()
    expect(destination(id)).not.toMatch(/history-error|interaction-idle|interaction-control__notice/)
  })
}


test("a reply from a retired browser connection cannot establish a current read", () => {
  const closed = {event:"close",generation:request.generation}
  const opened = {event:"open",generation:request.generation+1,deviceID:scope.deviceID}
  for (const rows of [[...snapshot,closed],[...snapshot,closed,opened],[request,closed,opened,result]]) {
    expect(() => verifyRead(rows,request.operation,scope.sessionID)).toThrow()
  }
  const resumed=[...snapshot,closed,opened,...snapshot.map(row=>({...row,generation:opened.generation}))]
  expect(verifyRead(resumed,request.operation,scope.sessionID)).toEqual({ ...result, generation: opened.generation })
})

test("a read classification alone cannot authorize a preview, a forecast or a hidden resource", () => {
  for (const [operation,scopeKind] of [["session.interaction.preview", "session"], ["providerUsage.forecast", "machine"], ["mcp.app.resource", "session"]]) {
    expect(() => verifyNetwork(scope, [{ ...request, operation, scope: scopeKind }])).toThrow()
  }
  for(const kind of ["session.step.started","session.tool.called","session.provider.request.recorded"]) {
    expect(() => verifyNetwork(scope, [{event:"fact",kind}])).toThrow()
  }
})


test("a current reply is retired immediately on carrier loss or frame error, not only after WebSocket close", () => {
  const opened = { event: "open", deviceID: scope.deviceID, generation: request.generation }
  const read = (rows: Record<string, unknown>[]) => verifyRead(rows, request.operation, scope.sessionID)
  expect(read([opened, ...snapshot])).toEqual(result)
  for (const event of ["carrierClose", "socketError", "close"]) {
    const loss = { event, generation: opened.generation }
    expect(() => read([opened, ...snapshot, loss])).toThrow()
    expect(() => read([opened, request, loss, result])).toThrow()
    const restored = [opened, ...snapshot, loss, { ...opened, generation: 3 }, ...snapshot.map(row => ({ ...row, generation: 3 }))]
    expect(read(restored)).toMatchObject({ generation: 3 })
  }
})

test("an acknowledged write cannot bridge a lost socket or a second peer", () => {
  const opened = { event: "open", deviceID: scope.deviceID, generation: request.generation }
  const pin = { ...request, operation: "session.pin" }
  const ack = { ...result, operation: pin.operation }
  const check = (rows: Record<string, unknown>[]) => verifyNetwork(scope, rows, [pin.operation])
  expect(() => check([opened, pin, ack])).not.toThrow()
  for (const event of ["carrierClose", "socketError", "close", "open"]) {
    const fault = { ...opened, event }
    expect(() => check([opened, pin, fault, ack])).toThrow()
    expect(() => check([opened, pin, ack, fault])).toThrow()
  }
  expect(() => check([opened, ...[pin, ack].map(row => ({ ...row, generation: 3 }))])).toThrow()
})


test("a stale, unanswered or mismatched read must not disappear between visits or at a recovery boundary", () => {
  const opened = { event: "open", deviceID: scope.deviceID, generation: request.generation }
  const check = (rows: Record<string, unknown>[]) => verifyNetwork(scope, [opened, ...rows])
  expect(() => check(snapshot)).not.toThrow()
  for (const rows of [[request], [result], [result, request], [...snapshot, result], [...snapshot, ...snapshot],
    [request, { ...result, request: "wrong" }], [request, { ...result, operation: "session.list" }],
    [request, { ...result, outcome: "unknown" }], [request, { ...result, settlement: "ACCEPTED" }]]) {
    expect(() => check(rows)).toThrow()
  }
})


type Rows = Record<string, unknown>[]
const active = ["index", `session/${scope.sessionID}/live`]
const resumedReads = [
  "session.snapshot", "session.todo.list", "session.autonomy.get", "session.permission.list", "session.guardrail.request.list",
  "session.form.list", "session.guardrail.status", "session.pending.list", "session.usageReport",
]
const readPair = (operation: string, generation: number, suffix = "", fields: Record<string, unknown> = {}): Rows => {
  const key = operation + suffix
  const read = { ...request, generation, operation, request: key, ...fields }
  const reply = { ...result, generation, operation, request: key, ...(operation === "session.list" ? { stale: false } : {}) }
  return [read, operation === "workspace.list" ? { ...reply, workspaces: [{ id: scope.workspaceID, local: true }] } : reply]
}
const liveReads = (generation: number, suffix = "") => resumedReads.flatMap(operation => readPair(operation, generation, suffix,
  operation === "session.form.list" ? { scope: "form" } : {}))
const trackRows = (generation: number, first: number): Rows => active.flatMap((track, i) => ["subscribe", "subscribeOk"].map(event => ({
  generation, event, requestID: first + i * 2, track,
})))
const fresh = (generation: number): Rows => [
  { event: "open", deviceID: scope.deviceID, generation },
  ...["notice.subscribe", "telemetry.consent.get", "workspace.list", "session.list"].flatMap(operation => readPair(operation, generation, "", {
    scope: "machine", sessionID: undefined, sessionsOnly: operation === "workspace.list", workspaceID: operation === "session.list" ? scope.workspaceID : undefined,
  })),
  ...trackRows(generation, 4), ...liveReads(generation),
]
const before = fresh(1)
const close = { event: "close", generation: 1 }
const restored = fresh(2)
const ended = active.map((track, i) => ({ event: "publishDone", track, code: 4, reason: "agent-lost", generation: 1, requestID: 4 + 2*i }))
const resubscribed = trackRows(1, 10)
const reloaded = liveReads(1, "-new")
const recovery = (kind: "offline" | "restart", after: Rows, tracks = active) =>
  verifyRecovery(scope, [...before, ...after], { kind, offset: before.length }, tracks)

test("offline must retire one socket before a single fresh socket proves this Session, its reads and both tracks", () => {
  const check = (rows: Rows) => recovery("offline", rows)
  expect(() => check([close, ...restored])).not.toThrow()
  expect(() => check([{ event: "socketError", generation: 1, socketError: true }, close, ...restored])).not.toThrow()
  for (const rows of [restored, [close], [close, ...fresh(1)], [close, ...fresh(3)], [close, ...restored, ...fresh(3)],
    [{ ...close, event: "carrierClose" }, ...restored], [{ ...close, generation: 2 }, ...restored],
    [restored[0]!, close, ...restored.slice(1)], [close, close, ...restored], [close, ...restored, close],
    [close, ...restored.filter(row => row.track !== "index")], [close, ...restored.filter(row => row.operation !== "telemetry.consent.get")],
    [close, ...restored, { event: "http", method: "POST" }]]) expect(() => check(rows)).toThrow()
})

test("a service restart must end and reacquire both original tracks on the same socket, not swallow arbitrary losses", () => {
  const check = (rows: Rows) => recovery("restart", rows)
  expect(() => check([...ended, ...resubscribed, ...reloaded])).not.toThrow()
  const refused = [
    { event: "subscribe", track: active[1], generation: 1, requestID: 8 },
    { event: "subscribeError", track: active[1], generation: 1, requestID: 8, code: 16, reason: "agent-unavailable" },
  ]
  expect(() => check([...ended, ...refused, ...resubscribed, ...reloaded])).not.toThrow()
  for (const first of [[], [ended[0]!], [...ended, ended[1]!], [ended[0]!, { ...ended[1], requestID: 4 }],
    [{ ...ended[0], reason: "other" }, ended[1]!], [{ ...ended[0], code: 1 }, ended[1]!],
    [...ended, refused[0]!], [...ended, refused[0]!, { ...refused[1], reason: "other" }],
    [...ended, refused[0]!, { ...refused[1], code: 1 }], [...ended, { event: "trackFailed", generation: 1 }]]) {
    expect(() => check([...first, ...resubscribed, ...reloaded])).toThrow()
  }
  for (const rows of [[close, ...restored], [...ended, ...trackRows(1, 4), ...reloaded], [...ended, ...reloaded, ...resubscribed],
    [...ended, ...resubscribed, ...resubscribed, ...reloaded], [...ended, ...resubscribed.slice(0, -1), ...reloaded],
    [...resubscribed, ...ended, ...reloaded], [...ended, ...resubscribed, ...reloaded, { event: "socketError", generation: 1 }]]) {
    expect(() => check(rows)).toThrow()
  }
})

const recoveries: ["offline" | "restart", Rows][] = [["offline", [close, ...restored]], ["restart", [...ended, ...resubscribed, ...reloaded]]]
for (const [kind, after] of recoveries) {
  test(`${kind} cannot use earlier, orphaned, refused, unrelated or incomplete reads to prove recovery`, () => {
    const check = (rows: Rows) => recovery(kind, rows)
    expect(() => check([...after])).not.toThrow()
    expect(() => recovery(kind, [...after], ["index"])).toThrow()
    for (const operation of resumedReads) {
      expect(() => check(after.filter(row => row.operation !== operation))).toThrow()
      for (const field of [{ outcome: "error" }, { settlement: "ACCEPTED" }, { generation: 5 }, { request: "unpaired" }]) {
        expect(() => check(after.map(row => row.operation === operation && row.event === "result" ? { ...row, ...field } : row))).toThrow()
      }
      expect(() => check(after.map(row => row.operation === operation && row.event === "request" ? { ...row, sessionID: "ses_other" } : row))).toThrow()
    }
    expect(() => check([...after, ...readPair("session.pin", kind === "offline" ? 2 : 1)])).toThrow()
    expect(() => verifyRecovery(scope, [...before.slice(0, -1), ...after], { kind, offset: before.length - 1 }, active)).toThrow()
  })
}


test("the landing keeps its draft and actions visible above the footer and separates a long title from its status", () => {
  const controls = ["Repository", "Message your agent", "Attach files", "New chat"].map(label => ({ label, fits:true, hit:true }))
  const row = { titleWidth:205, gap:24, metaGap:24 }
  const check = (change: Record<string, unknown>) => verifyLanding({ editorTop:520, scroll:0, controls, rows:[row,row], ...change })
  expect(() => check({})).not.toThrow()
  for (const delta of [{ scroll:1 }, { rows:[] }, { rows:[row] }, { editorTop:-1 }, { rows:[row,{ ...row, gap:-1 }] },
    { rows:[{ ...row, titleWidth:0 },row] }, { rows:[row,{ ...row, metaGap:-1 }] }]) expect(() => check(delta)).toThrow()
  for (const control of controls) {
    expect(() => check({ controls:controls.filter(item=>item!==control) })).toThrow()
    for (const delta of [{ fits:false },{ hit:false }]) {
      expect(() => check({ controls:controls.map(item=>item===control ? {...item,...delta} : item) })).toThrow()
    }
  }
})

test("a cancellation or a late reply never establishes completed traffic, even with a matching or replacement reply", () => {
  const opened = { event:"open", deviceID:scope.deviceID, generation:request.generation }
  const cancelled = { event:"cancel", generation:request.generation, request:request.request, operation:request.operation, outgoing:true, matched:true, target:"request" }
  const check = (rows: Rows) => verifyNetwork(scope,[opened,...rows])
  const replacement = snapshot.map(row => ({ ...row, request:"replacement" }))
  expect(() => check([...snapshot,...replacement])).not.toThrow()
  for (const row of [cancelled,{ ...cancelled, outgoing:false },{ ...cancelled, matched:false },{ ...cancelled, target:"transfer" },{ ...cancelled, event:"lateResult" }]) {
    expect(() => check([request,row,...replacement])).toThrow()
    expect(() => check([request,row,result,...replacement])).toThrow()
    expect(() => check([...snapshot,row])).toThrow()
    expect(() => verifyRead([request,row,result],request.operation,scope.sessionID)).toThrow()
  }
})

for (const action of ["pin", "unpin"] as const) {
  test(`${action} must follow the settled workspace and Session inventory, not overtake an older read`, () => {
    const op = `session.${action}`
    const change = readPair(op, 1)
    const workspace = readPair("workspace.list", 1, "-refresh", { scope: "machine", sessionsOnly: true, sessionID: undefined })
    const listed = readPair("session.list", 1, "-refresh", { scope: "machine", workspaceID: scope.workspaceID, sessionID: undefined })
    const refreshed = readPair("session.list", 1, "-updated", { scope: "machine", workspaceID: scope.workspaceID, sessionID: undefined })
    const event = { event: "fact", kind: `${op}ned`, track: active[1], requestID: 6, seq: "1", generation: 1 }
    const check = (rows: Rows) => verifyNetwork(scope, [...before, ...rows, event, ...refreshed], [op])
    expect(() => check([...workspace, ...listed, ...change])).not.toThrow()
    expect(() => check([workspace[0]!, change[0]!, workspace[1]!, ...listed, change[1]!])).toThrow()
    expect(() => check([...workspace, listed[0]!, ...change, listed[1]!])).toThrow()
    const cancelled = { ...listed[0], event: "cancel", outgoing: true, target: "request", matched: true }
    expect(() => check([...workspace, listed[0]!, ...change, cancelled, { ...listed[1], event: "lateResult" }])).toThrow()
  })

  test(`${action} cannot use a stale, duplicate or sibling event as proof for a selected Session`, () => {
    const op = `session.${action}`
    const change = readPair(op, 1)
    const event = { event: "fact", kind: `${op}ned`, track: active[1], requestID: 6, seq: "1", generation: 1 }
    const inventory = readPair("session.list", 1, "-updated", { scope: "machine", workspaceID: scope.workspaceID, sessionID: undefined })
    const check = (rows: Rows) => verifyNetwork(scope, [...before, ...rows, ...inventory], [op])
    expect(() => check([...change, event])).not.toThrow()
    expect(() => check([change[0]!, event, change[1]!])).not.toThrow()
    for (const rows of [[event, ...change], [...change, event, event], [...change, { ...event, track: "session/ses_other/live" }],
      [...change, { ...event, requestID: 4 }], [...change, { ...event, seq: undefined }], [...change, { ...event, kind: action === "pin" ? "session.unpinned" : "session.pinned" }]]) {
      expect(() => check(rows)).toThrow()
    }
    expect(() => verifyNetwork(scope, [...before, event])).toThrow()
  })

  test(`${action} in a live Session needs its own fact and a successful same-workspace listing after the acknowledgement`, () => {
    const op = `session.${action}`
    const change = readPair(op, 1)
    const event = { event: "fact", kind: `${op}ned`, track: active[1], requestID: 6, seq: "2", generation: 1 }
    const latest = readPair("session.list", 1, "-updated", { scope: "machine", workspaceID: scope.workspaceID, sessionID: undefined })
    const check = (rows: Rows) => verifyNetwork(scope, [...before, ...rows], [op])
    expect(() => check([...change, ...latest, event])).not.toThrow()
    expect(() => check([change[0]!, event, change[1]!, ...latest])).not.toThrow()
    for (const rows of [[...change, ...latest], [...change, event], [...latest, ...change, event], [change[0]!, ...latest, change[1]!, event],
      [...change, event, latest[0]!, { ...latest[1], outcome: "error" }], [...change, event, { ...latest[0], workspaceID: undefined }, latest[1]!],
      [...change, event, latest[0]!, { ...latest[1], stale: true }], [...change, event, latest[0]!, { ...latest[1], stale: undefined }],
      [...change, event, { event: "publishDone", track: active[1], generation: 1, requestID: 6 }, ...latest]]) {
      expect(() => check(rows)).toThrow()
    }
  })
}

const queryHash = "ab".repeat(32)
const invalidation = { event: "inventoryInvalidated", generation: 1, outgoing: false }
const timed = (rows: Rows): Rows => rows.map((row, i) => ({ atMs: i + 1, ...row }))
function pinRefresh(operation: string) {
  const page = { event: "request", generation: 1, scope: "machine", operation: "session.list", workspaceID: scope.workspaceID, queryHash, request: "45" }
  const reply = { event: "result", generation: 1, settlement: "COMPLETED", outcome: "success" }
  const prefix = [...before, ...readPair(operation, 1)]
  const refresh: Rows = [
    page, invalidation, ...readPair("session.review.list", 1, "-refresh"),
    { event: "cancel", target: "request", matched: true, outgoing: true, generation: 1, operation: page.operation, request: "45" },
    { event: "request", generation: 1, scope: "machine", operation: "workspace.list", request: "50", sessionsOnly: true },
    { event: "fact", generation: 1, kind: `${operation}ned`, requestID: 6, track: active[1], seq: "1" },
    { ...reply, operation: "workspace.list", request: "50", workspaces: [{ id: scope.workspaceID, local: true }] },
    { ...page, request: "52" }, { ...reply, operation: page.operation, request: "52", stale: false },
  ]
  const lineage = { generation: 1, request: "45", invalidation: prefix.length + 1, inventory: "50", replacement: "52", queryHash }
  return { prefix, refresh, lineage }
}

for (const op of ["session.pin", "session.unpin"]) {
  test(`${op} records an invalidated post-write page separately from its completed replacement`, () => {
    const proof = pinRefresh(op)
    const trace = timed([...proof.prefix, ...proof.refresh])
    expect(verifyNetwork(scope, trace, [op])).toEqual([proof.lineage])
    expect(verifyRead(trace, "session.list", undefined, row => row.workspaceID === scope.workspaceID)).toMatchObject({ request: "52" })
    expect(() => verifyRead(trace, "session.list", undefined, row => row.request === "45")).toThrow()
    expect(() => verifyNetwork(scope, trace)).toThrow()
    expect(() => verifyNetwork(scope, timed([...before, ...proof.refresh.slice(0, 6), ...proof.prefix.slice(before.length), ...proof.refresh.slice(6)]), [op])).toThrow()
    const held = [...proof.prefix.slice(0, -1), proof.refresh[0]!, proof.prefix.at(-1)!, ...proof.refresh.slice(1)]
    expect(() => verifyNetwork(scope, timed(held), [op])).toThrow()
    for (const event of ["subscribe", "subscribeOk"]) {
      const live = trace.find(row => row.event === event && row.track === active[1])!
      expect(() => verifyNetwork(scope, trace.filter(row => row !== live), [op])).toThrow()
      expect(() => verifyNetwork(scope, timed([...trace, { ...live, atMs: trace.length + 1 }]), [op])).toThrow()
    }
    expect(() => verifyNetwork(scope, trace.map(row => row.event === "open" ? { ...row, deviceID: "dev_foreign" } : row), [op])).toThrow()
    expect(() => verifyNetwork(scope, trace.filter(row => row.track !== active[1]), [op])).toThrow()
    for (const requestID of [4, undefined, 0]) {
      expect(() => verifyNetwork(scope, trace.map(row => row.track === active[1] ? { ...row, requestID } : row), [op])).toThrow()
    }
    expect(() => verifyNetwork(scope, trace.map(row => row.request === "52" && row.event === "result" ? { ...row, bytes: 20, chunks: 1 } : row), [op])).toThrow()
    expect(() => verifyNetwork(scope, trace.map(row => row.event === "result" && row.operation === op ? { ...row, errorType: "refused" } : row), [op])).toThrow()
  })
}

test("an interrupted first workspace page needs its own invalidation and fresh equivalent page, not carousel traffic", () => {
  const base = [before[0]!, ...trackRows(1, 4).slice(0, 2), ...readPair("workspace.list", 1, "-initial", { scope: "machine", sessionID: undefined, sessionsOnly: true })]
  const cycle = (suffix: string) => pinRefresh("session.pin").refresh.filter(row => row.event !== "fact" && row.operation !== "session.review.list")
    .map(row => typeof row.request === "string" ? { ...row, request: `${row.request}${suffix}` } : row)
  const first = cycle("")
  const carousel = readPair("session.list", 1, "-carousel", { scope: "machine", sessionID: undefined })
  const rows = [...base, first[0]!, ...carousel, ...first.slice(1)]
  const check = (rows: Rows) => supersededPages(timed(rows), scope.workspaceID)
  const lineage = { generation: 1, request: "45", inventory: "50", replacement: "52", invalidation: base.length + 3, queryHash }
  expect(check(rows)).toEqual([lineage])
  expect(check([...rows, ...cycle("0")])).toEqual([lineage, { ...lineage, request: "450", inventory: "500", replacement: "520", invalidation: rows.length + 1 }])
  for (const invalid of [rows.slice(1), rows.filter(row => row.event !== "subscribeOk"), [...rows, ...first], [...rows, carousel[1]!],
    [...rows, ...cycle("0").filter(row => row !== invalidation)], [...rows, { event: "lateResult", generation: 1, request: "45" }],
    [...rows.slice(0, -2), ...cycle("0").slice(-2).map(row => ({ ...row, workspaceID: undefined }))],
    [...rows, { event: "close", generation: 1 }], [...rows, { event: "unrecognized", generation: 1 }],
    [...rows, ...readPair("session.list", 1, "-next").slice(0, 1)]]) expect(() => check(invalid)).toThrow()
  expect(() => supersededPages(timed(rows), "wsp_other")).toThrow()
  expect(() => check(rows.map(row => row.event === "cancel" ? { ...row, atMs: lineage.invalidation + 1 } : row))).toThrow()
  expect(() => check(rows.map(row => row.event === "inventoryInvalidated" ? { ...row, request: "45" } : row))).toThrow()
  expect(() => check(rows.toSpliced(lineage.invalidation, 0, invalidation))).toThrow()
  expect(() => check(rows.map(row => row.track === "index" ? { ...row, requestID: 0 } : row))).toThrow()
  expect(() => check(rows.map(row => row.event === "cancel" ? { ...row, outcome: "success" } : row))).toThrow()
  expect(() => check(rows.filter(row => row.request !== "workspace.list-initial"))).toThrow()
  expect(() => check(rows.map(row => row.request === "workspace.list-initial" && row.event === "result" ? { ...row, workspaces: [] } : row))).toThrow()
})

test("only the exact ordered invalidation, cancellation, inventory and current replacement can close a pin visit", () => {
  const op = "session.pin"
  const proof = pinRefresh(op)
  const rows = proof.refresh
  const check = (events: Rows) => verifyNetwork(scope, timed([...proof.prefix, ...events]), [op])
  for (const [index, change] of [
    [0, { workspaceID: undefined }], [0, { workspaceID: "wsp_other" }], [0, { scope: "session" }], [0, { queryHash: undefined }],
    [0, { queryHash: "private-query" }], [0, { operation: "session.snapshot" }], [0, { generation: 2 }], [0, { sessionID: scope.sessionID }],
    [1, { outgoing: true }], [1, { outgoing: undefined }], [1, { generation: 2 }], [1, { atMs: 0 }], [1, { event: "fact", kind: "session.pinned" }],
    [4, { matched: false }], [4, { outgoing: false }], [4, { target: "transfer" }], [4, { operation: "session.pin" }], [4, { request: "52" }],
    [4, { event: "lateResult" }], [4, { generation: 2 }], [4, { atMs: NaN }], [4, { request: undefined }],
    [5, { sessionsOnly: false }], [5, { scope: "workspace" }], [5, { workspaceID: "wsp_other" }], [5, { request: "45" }],
    [7, { workspaces: [] }], [7, { workspaces: [{ id: scope.workspaceID, local: false }] }], [7, { outcome: "error" }],
    [7, { settlement: "ACCEPTED" }], [7, { request: "51" }], [7, { generation: 2 }],
    [8, { queryHash: "ba".repeat(32) }], [8, { queryHash: undefined }], [8, { request: "45" }], [8, { scope: "session" }],
    [8, { workspaceID: undefined }], [8, { operation: "session.get" }], [8, { generation: 2 }], [8, { sessionID: scope.sessionID }],
    [9, { stale: true }], [9, { stale: undefined }], [9, { outcome: "error" }], [9, { settlement: "ACCEPTED" }],
    [9, { errorType: "ycoding.v5.InvalidRequestError" }], [9, { generation: 2 }], [9, { atMs: -1 }],
  ] as const) expect(() => check(rows.map((row, i) => i === index ? { ...row, ...change } : row))).toThrow()
  for (const index of [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]) expect(() => check(rows.filter((_, i) => i !== index))).toThrow()
  for (const index of [0, 4, 5, 6, 7, 8, 9]) expect(() => check([...rows, rows[index]!])).toThrow()
  for (const [a, b] of [[0, 1], [1, 4], [4, 5], [5, 7], [7, 8], [8, 9]] as const) {
    expect(() => check(rows.map((item, i) => i === a ? rows[b]! : i === b ? rows[a]! : item))).toThrow()
  }
  for (const event of ["result", "lateResult"]) expect(() => check([...rows, { ...rows[9], event, request: "45" }])).toThrow()
  const extra = readPair("session.list", 1, "-other", { scope: "machine", sessionID: undefined, workspaceID: scope.workspaceID, queryHash: "cd".repeat(32) })
  expect(() => check([...rows.slice(0, 8), ...extra, ...rows.slice(8)])).toThrow()
  expect(() => check([...extra, ...rows])).toThrow()
  expect(() => check([...rows, ...extra])).toThrow()
  expect(() => check([...rows, ...readPair("session.interaction.preview", 1)])).toThrow()
  expect(() => check([...rows, ...readPair("session.snapshot", 1, "-wrong", { sessionID: "ses_sibling" })])).toThrow()
  expect(() => check([...rows, { generation: 1, event: "trackFailed", track: "index", requestID: 4 }])).toThrow()
})

test("a stale Session page or unverified bulk result cannot authorize the next action", () => {
  const current = readPair("session.list", 1, "-initial", { scope: "machine", sessionID: undefined, workspaceID: scope.workspaceID })
  expect(() => verifyRead(current, "session.list")).not.toThrow()
  for (const change of [{ stale: true }, { stale: undefined }, { bytes: 22, chunks: 1 }, { errorCode: "denied" }]) {
    expect(() => verifyRead([current[0]!, { ...current[1], ...change }], "session.list")).toThrow()
  }
})

test("a pin wait continues through revalidation and outstanding reads but other visits reject any cancellation", async () => {
  const pin = pinRefresh("session.pin")
  const trace = timed([...pin.prefix, ...pin.refresh, ...readPair("coordination.settings", 1, "-late", { scope: "machine", sessionID: undefined })])
  const pending = trace.splice(pin.prefix.length + 5)
  const observer = { trace, duplicates: () => [], generation: () => 1, active: () => active, flush: async () => { trace.push(...pending.splice(0, 2)) } }
  await waitForReplies(observer, scope)
  expect(pending).toHaveLength(0)
  expect(trace.at(-1)?.operation).toBe("coordination.settings")
  await strict.rejects(waitForReplies(observer))
  await strict.rejects(waitForReplies({ ...observer, generation: () => 2 }, scope))
  await strict.rejects(waitForReplies({ ...observer, active: () => ["index"] }, scope))
  await strict.rejects(waitForReplies({ ...observer, duplicates: () => [active] }, scope))
  trace.push({ ...pin.refresh[4], event: "lateResult", atMs: trace.length + 1 })
  await strict.rejects(waitForReplies(observer, scope))
})

test("the pin capture survives confirmation and a separate view shows Unpin before restoring the same Session", () => {
  const control = { role: "BUTTON", label: "Unpin", hit: true, inView: true, inPage: true, disabled: false }
  const frame = {
    ...scope, managed: scope.sessionID, review: SCREEN_LIST[72]!.name, events: [73], hash: "#screen/73", path: "/remote/session",
    strip: [0, 890, 1363, 46], overflow: 0, viewport: [1363, 936, 1], theme: "dark", target: true, targetOnScreen: true,
    busy: [], errors: [], phone: false, scoped: true, directory: false, controls: [control],
  }
  const original = { file: "pin-settledView.png", sha256: "cd".repeat(32), viewport: frame.viewport }
  const settledView = { frame, original }
  const check = (proof: Record<string, unknown>) => verifyPinView(scope, proof, "session.pin")
  expect(() => check({ settledView })).not.toThrow()
  const reopened = { frame, original: { ...original, file: "unpin-reopened.png" } }
  const undo = { frame: { ...frame, controls: [{ ...control, label: "Pin" }] }, original: { ...original, file: "unpin-settledView.png" } }
  const unpin = (proof: Record<string, unknown>) => verifyPinView(scope, proof, "session.unpin")
  expect(() => unpin({ reopened, settledView: undo })).not.toThrow()
  for (const bad of [{}, { settledView: undo }, { reopened: undo, settledView: undo }, { reopened, settledView },
    { reopened: { ...reopened, frame: { ...frame, managed: "ses_other" } }, settledView: undo }]) expect(() => unpin(bad)).toThrow()
  for (const bad of [{ confirmed: true }, { confirmed: settledView }, { settledView, confirmed: true }, { settledView: true },
    { settledView: { frame } }, { settledView: { ...settledView, original: { ...original, file: "pin-confirmed.png" } } }]) expect(() => check(bad)).toThrow()
  for (const bad of [{ inView: false }, { hit: false }, { disabled: true }, { label: "Pin" }, { inPage: false }]) {
    expect(() => check({ settledView: { original, frame: { ...frame, controls: [{ ...control, ...bad }] } } })).toThrow()
  }
})

test("restart keeps genuine inbound inventory controls separate from track receipts", () => {
  expect(() => recovery("restart", [...ended, invalidation, ...resubscribed, ...reloaded])).not.toThrow()
  expect(() => recovery("restart", [...ended, { ...invalidation, outgoing: true }, ...resubscribed, ...reloaded])).toThrow()
})

test("offline retirement must reject the previous socket arriving after a new open or a slow-recipient limit", () => {
  const fault = { event: "carrierClose", generation: 1, code: 1013, reason: "LIMIT:slow-recipient", outgoing: false }
  expect(() => recovery("offline", [close, ...restored])).not.toThrow()
  for (const rows of [[restored[0]!, fault, close, ...restored.slice(1)], [fault, close, ...restored],
    [close, restored[0]!, { ...result, generation: 1 }, ...restored.slice(1)], [close, ...restored, { event: "cancel", generation: 2 }]]) {
    expect(() => recovery("offline", rows)).toThrow()
  }
})

const selectedFrame = (id: number) => ({
  path: "/remote/session", hash: `#screen/${id}`, review: SCREEN_LIST[id - 1]!.name, events: [id], phone: false,
  target: true, targetOnScreen: true, busy: [], deviceID: scope.deviceID, sessionID: scope.sessionID, overflow: 0, strip: [0, 890, 1363, 46],
  theme: "dark", viewport: [1363, 936, 1], errors: [], scoped: true, directory: false,
})

for (const [id, group, content] of [
  [76, "Session tools", '[data-suite-surface="session-goal"] input[aria-label="Goal"]'],
  [77, "Session tools", '[data-suite-surface="profile-effort"] input[aria-label="Search models"]'],
  [97, "Files & results", '.focus-changes[data-active-section="compare"]'],
  [98, "Files & results", '.focus-changes[data-active-section="restore"]'],
] as const) {
  test(`#${id} requires the selected page and its real control, not the resident composer or a companion tab`, () => {
    const entry = SCREEN_LIST[id - 1]!
    expect(destination(id)).toContain(`.suite-page[aria-label="${group}"]`)
    expect(destination(id)).toContain(content)
    expect(destination(id)).not.toMatch(/popover|:disabled|,/)
    const frame = { ...selectedFrame(id), heading: entry.name, group, selectedPage: entry.name, pageList: true }
    const check = (delta: Record<string, unknown>) => verifyFrame(entry, scope, { ...frame, ...delta }, [1363, 936])
    expect(() => check({})).not.toThrow()
    for (const changed of [{ heading: "Session companion" }, { group: "Settings" }, { selectedPage: "Manage session" }, { pageList: false }]) {
      expect(() => check(changed)).toThrow()
    }
  })
}

test("the selected Changes section has both headings and keeps the stable companion name and Close action", () => {
  for (const [id, title] of [[21, "Changes"], [22, "Review"]] as const) {
    const check = (companion: unknown[]) => verifyFrame(SCREEN_LIST[id - 1]!, scope, { ...selectedFrame(id), companion }, [1363, 936])
    expect(() => check([title, title, "Session companion", 1])).not.toThrow()
    for (const changed of [[title, "Session companion", "Session companion", 1], ["Session companion", title, "Session companion", 1],
      [title, title, "Changes", 1], [title, title, "Session companion", 0]]) expect(() => check(changed)).toThrow()
  }
})

test("unreported meetings require recovery actions without an invented duration, silence or end", () => {
  for (const id of [27, 114]) {
    const check = (meeting: unknown[]) => verifyFrame(SCREEN_LIST[id - 1]!, scope, { ...selectedFrame(id), meeting }, [1363, 936])
    expect(() => check(["MEETINGS", "No meeting selected", "New meeting", "Audio sources"])).not.toThrow()
    for (const heading of ["MEETING ENDED · 00:00", "MEETING IN PROGRESS", "MEETINGS · 00:00"]) {
      expect(() => check([heading, "No meeting selected", "New meeting", "Audio sources"])).toThrow()
    }
    expect(() => check(["MEETINGS", "No speech detected", "New meeting", "Audio sources"])).toThrow()
    expect(() => check(["MEETINGS", "No meeting selected"])).toThrow()
  }
})

test("idle control must be centered, compact, clear of notices, not a live grant or a clipped action", () => {
  for (const id of [31, 43, 48]) {
    const check = (idle: unknown[]) => verifyFrame(SCREEN_LIST[id - 1]!, scope, { ...selectedFrame(id), idle }, [1363, 936])
    expect(() => check([530.5, 252, 302, 46, 252, 740, true])).not.toThrow()
    for (const changed of [[530.5, 251, 302, 46, 252, 740, true], [530.5, 695, 302, 46, 252, 740, true],
      [274.5, 260, 444, 58, 252, 740, true], [530.5, 252, 302, 46, 252, 740, false], []]) expect(() => check(changed)).toThrow()
  }
})

test("the location path must fit the list and artwork and the selected component row must be reachable", () => {
  for (const id of [72, 130, 131, 132, 133, 134, 135]) {
    const entry = SCREEN_LIST[id - 1]!
    const field = id === 72 ? "pathsFit" : "selectedVisible"
    const check = (delta: Record<string, unknown>) => verifyFrame(entry, scope, { ...selectedFrame(id), selectedPage: entry.name, [field]: true, ...delta }, [1363, 936])
    expect(() => check({})).not.toThrow()
    expect(() => check({ [field]: false })).toThrow()
    if (id !== 72) expect(() => check({ selectedPage: "Session goal" })).toThrow()
  }
})
