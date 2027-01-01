import { strict } from "node:assert"
import { createHash } from "node:crypto"
import { mkdir, readFile, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { isAbsolute, join } from "node:path"
import { MutationClass, PeerRole, remoteDescriptors, ScopeKind } from "@ycoding-ai/remote"
import { MOQ_PUBLISH_DONE_GOING_AWAY, MOQ_REQUEST_ERROR_DOES_NOT_EXIST } from "../../shared/src/protocol/v5/moq"
import { checkReads } from "./phone-connected-observer"
import { supersededPages } from "./connected-inventory"
import { SCREEN_GROUPS, SCREEN_LIST, type ScreenEntry } from "../src/remote/ui/screen-index-model"
import { decodeArray, decodeNumber, decodeRecord, decodeString, type Page } from "./cdp"

export type WideScope = { deviceID: string; workspaceID: string; sessionID: string }
export type WideEvidence = Awaited<ReturnType<typeof wideEvidence>>
export const sizes = [[1363, 936], [950, 816]] as const
export const editor = ".composer-resident:not([inert]) textarea.composer__input:enabled"
const focus = '.conversation-pane[data-session-view="focus"]'
const context = '#session-companion-panel:not([inert]) .focus-context'
const control = '.interaction-idle,.interaction-control--pill'
const settings = '[aria-label="Settings details"] .preferences__heading h1'
const targets: Readonly<Record<number, string>> = {
  1: `${focus}:has([data-transcript-state=empty],.transcript-navigation)`,
  2: '.conversation-pane[data-session-view="board"]', 3: '.conversation-pane[data-session-view="timeline"]',
  7: '.project-empty[data-view="overview"],.project-overview', 8: '[data-ops-workspace="team"]',
  9: '[data-ops-workspace="subagents"]', 10: '[data-ops-workspace="shells"]',
  11: '[data-ops-workspace="subagents"] .op-page__detail[aria-label="Agent detail"]',
  12: '[data-ops-workspace="shells"] .op-page__detail[aria-label="Shell output"]',
  14: context, 15: `${context} [aria-controls="focus-context-group-tools"][aria-expanded=true]`, 18: `${focus} .transcript-navigation__history-error,${focus} [data-block]`,
  19: `${focus} .transcript-navigation__history-error,${focus} [data-block]`,
  21: '.focus-changes[data-active-section="changes"]', 22: '.focus-changes[data-active-section="review"]',
  31: control, 32: control, 33: '.interaction-control__draw,.interaction-draw-tools',
  34: '.composer-shortcuts:popover-open[aria-label="Add to conversation"]',
  35: '.model-control__surface [role="listbox"],.model-control__trigger:disabled',
  36: '.composer-shortcuts:popover-open[aria-label="Voice commands"]',
  37: '.composer-shortcuts:popover-open[aria-label="Meeting or Live Control"]',
  38: '.composer-shortcuts:popover-open[aria-label="More workspace tools"]',
  39: '[data-ops-workspace="team"] [role=menu],[data-ops-workspace="team"] .team-ops__machine-menu',
  40: context, 41: context, 43: '.interaction-control__draw,.interaction-draw-tools',
  44: '.composer__catalog-retry,.model-control__trigger', 45: `${focus} .transcript-navigation__history-error,${focus} [data-block]`,
  48: control, 64: '.access-start .access-machines', 65: '.account-card', 66: '[data-invite-required]',
  67: '[data-pairing-card]', 68: '[data-connection-recovery]', 69: '.command-palette-page #command-palette-input',
  70: '[data-suite-surface="notifications-inbox"]', 71: '.sessions-page__content',
  72: '.session-tool-page [aria-label="Workspaces"]', 73: '.session-page__card input[aria-label="Session title"]',
  74: '.session-tool-page .access-row', 75: '.session-tool-page .session-tool-page__actions',
  76: '.suite-page[aria-label="Session tools"] [data-suite-surface="session-goal"] input[aria-label="Goal"]',
  77: '.suite-page[aria-label="Session tools"] [data-suite-surface="profile-effort"] input[aria-label="Search models"]',
  78: '.session-tool-page [aria-label="Prompts"],.session-tool-page__empty',
  79: '[data-suite-surface="tool-details"] [role=status]',
  80: '.session-tool-page .session-tool-page__empty,.session-tool-page__actions',
  81: '.workspaces-page', 82: 'form.project-create', 83: '.project-empty[data-view=home],.project-home',
  84: '.project-empty[data-view=sessions],.projects-detail [role=tabpanel]',
  85: '.project-empty[data-view=settings],.projects-detail [role=tabpanel]',
  86: '.project-empty[data-view=execution],.projects-detail [role=tabpanel]',
  87: '.office-floor', 88: '[data-suite-surface="team-review"]', 94: '[data-suite-surface="decision-history"]',
  95: '[data-suite-surface="skill-conflict"]', 96: '.workspace-files--page .workspace-files__tree',
  97: '.suite-page[aria-label="Files & results"] .focus-changes[data-active-section="compare"]',
  98: '.suite-page[aria-label="Files & results"] .focus-changes[data-active-section="restore"]',
  99: '.artifact-viewer', 100: '[data-mcp-picker]', 112: '.voice-conversation', 115: '.mac-setup',
  116: '[data-suite-surface="manual-takeover"] [role=status]',
}
const meetings: Readonly<Record<number, string>> = {
  23: "home", 24: "live", 25: "paused", 26: "ask", 27: "recap", 42: "sources", 47: "disconnected", 113: "translation", 114: "empty",
}
const reports = ["Overview", "Models", "Daily", "Hourly", "Monthly", "Sessions", "Projects", "Stats", "Agents", "Prompts", "Tasks", "Incidents", "Usage"]

export function destination(id: number) {
  strict(Number.isInteger(id) && id > 0 && id <= 135)
  if ([4, 5, 6, 13, 16, 17, 20].includes(id)) return `#session-companion-panel:not([inert]) .quick-dock[data-screen="${id}"]`
  if (meetings[id]) return `[data-meeting-screen="${meetings[id]}"] .meeting-surface`
  if ([28, 29, 30, 46].includes(id)) return `[data-voice-screen="${id}"]`
  if ((id >= 49 && id <= 63) || (id >= 101 && id <= 111)) return settings
  if (id >= 89 && id <= 93) return `[data-request-screen="${id}"]`
  if (id >= 117 && id <= 129) return `.usage-page[data-report-screen="${id}"][data-active-report="${reports[id - 117]}"]`
  if (id >= 130) return `.component-state[data-component-state="${id}"]`
  const selector = targets[id]
  strict(selector, `Missing screen ${id}`)
  return selector
}

function expectedPath(id: number) {
  if (id === 7 || (id >= 82 && id <= 86)) return "/remote/projects"
  if (id === 71) return "/remote/sessions"
  if (id === 81) return "/remote/workspaces"
  if (id >= 117 && id <= 129) return "/remote/usage"
  if (destination(id) === settings || [29, 30, 46, 65, 66].includes(id)) return "/remote/settings"
  return "/remote/session"
}

export function verifyFrame(entry: ScreenEntry, scope: WideScope, frame: Record<string, unknown>, size: readonly [number,number]) {
  const id = entry.number
  strict.equal(frame.path, expectedPath(id), "Wrong product route")
  strict.equal(frame.hash, `#screen/${id}`)
  strict.equal(frame.review, entry.name)
  strict.deepEqual(frame.events, [id], "A single action must deliver precisely one destination")
  strict.equal(frame.target, true, `Expected visible ${destination(id)}`)
  strict.equal(frame.targetOnScreen, true, "The destination is wholly outside its viewport or scrolled behind another surface")
  strict.equal(frame.directory, false)
  strict.equal(frame.scoped, true)
  strict.deepEqual(frame.busy, [], "Destination is not settled")
  strict.equal(frame.phone, false)
  strict.deepEqual(frame.errors, [])
  strict.deepEqual(frame.viewport, [...size, 1])
  strict.deepEqual(frame.strip, [0, size[1] - 46, size[0], 46])
  strict.equal(frame.overflow, 0)
  strict.equal(frame.theme, "dark")
  if (frame.path === "/remote/session" || frame.sessionID) strict.equal(frame.sessionID, scope.sessionID)
  if (frame.path === "/remote/session" || frame.deviceID) strict.equal(frame.deviceID, scope.deviceID)
  if (destination(id) === settings || id >= 117 && id <= 129) strict.equal(frame.heading, entry.name)
  if (id === 16 || id === 17) strict.deepEqual(frame.usage, id === 16 ? ["7 days", "Tokens"] : ["4 weeks", "Cost"])
  if (id === 18 || id === 19 || id === 45) strict.match(decodeString(frame.answer), id === 18 ? /3D assembly/ : id === 19 ? /rollout/ : /real update failure/)
  if (id === 21 || id === 22) strict.deepEqual(frame.companion, [entry.name, entry.name, "Session companion", 1])
  if (id === 27 || id === 114) strict.deepEqual(frame.meeting, ["MEETINGS", "No meeting selected", "New meeting", "Audio sources"])
  if (id === 31 || id === 43 || id === 48) {
    const [left, top, width, height, upper, lower, clear] = decodeArray(value => value)(frame.idle)
    strict.equal(width, 302)
    strict.equal(height, 46)
    strict.equal(decodeNumber(left) + width / 2, size[0] / 2)
    strict(decodeNumber(top) >= decodeNumber(upper) && decodeNumber(top) + height <= decodeNumber(lower), "Idle pill overlaps a notice or bottom control")
    strict.equal(clear, true, "The idle question and its controls must be usable without a grant")
  }
  if (id === 1) strict.equal(frame.editor, true)
  if (id === 67) strict.equal(frame.issued, false)
  if (id === 72) strict.equal(frame.pathsFit, true, "The selected workspace path must fit its artwork and list")
  if (id === 73) strict.equal(frame.managed, scope.sessionID)
  if (id === 76 || id === 77 || id === 97 || id === 98) {
    strict.equal(frame.heading, entry.name)
    strict.equal(frame.group, id === 76 || id === 77 ? "Session tools" : "Files & results")
    strict.equal(frame.selectedPage, entry.name)
    strict.equal(frame.pageList, true)
  }
  if (id >= 130 && id <= 135) {
    strict.equal(frame.selectedPage, entry.name)
    strict.equal(frame.selectedVisible, true, "Selected component page is outside the navigation rail")
  }
  if (id === 79 || id === 116) {
    strict.equal(frame.heading, entry.name)
    strict.match(decodeString(frame.prerequisite), id === 79 ? /^No tool calls\b/ : /^No active target\b/)
    const action = id === 79 ? "Session library" : "Mac setup"
    strict(decodeArray(decodeRecord)(frame.controls).some(control => control.label === action && control.inPage === true &&
      control.hit === true && control.inView === true && control.disabled === false), `Missing recovery action: ${action}`)
  }
  if (id === 96) strict.equal(frame.localFile, true)
  if (id === 117) {
    strict.equal(frame.collection, "Collection undecided")
    strict.equal(frame.featureBeforeMore, true)
    const published = decodeString(frame.publication)
    strict.equal(new Date(published).toISOString(), published)
  }
}

export function verifyLanding(layout: Record<string, unknown>) {
  strict.equal(layout.scroll, 0, "Opening the landing must not scroll the workspace")
  strict(decodeNumber(layout.editorTop) > 0)
  const controls = decodeArray(decodeRecord)(layout.controls)
  for (const label of ["Repository", "Message your agent", "Attach files", "New chat"]) {
    strict.equal(controls.filter(row => row.label === label).length, 1, `Missing or duplicate landing control: ${label}`)
  }
  for (const row of controls) {
    strict(row.fits === true && row.hit === true, `Obscured landing control: ${decodeString(row.label)}`)
  }
  const rows = decodeArray(decodeRecord)(layout.rows)
  strict.equal(rows.length, 2)
  for (const row of rows) {
    strict(decodeNumber(row.titleWidth) > 0 && decodeNumber(row.gap) >= 0 && decodeNumber(row.metaGap) >= 0, "Recent Session columns overlap")
  }
}

type Trace = readonly Record<string, unknown>[]
const reads = new Set([
  "workspace.list", "session.list", "session.get", "session.status", "session.snapshot", "session.log.read", "session.todo.list",
  "session.autonomy.get", "session.permission.list", "session.guardrail.request.list", "session.guardrail.status", "session.form.list",
  "session.pending.list", "session.review.list", "session.compaction.list", "session.usageReport", "session.side-chat.list",
  "session.subagent.list", "session.team.shell.list", "session.family.activity", "session.interaction.status", "session.interaction.detail",
  "session.interaction.capabilities", "session.capturedChanges.list", "session.scenario.list", "session.skills", "session.file.read",
  "agent.settings.get", "autonomyDefaults.get", "catalog.get", "coordination.list", "coordination.settings", "dots.get", "fs.browse",
  "incident.report", "incident.recent", "integration.switches.get", "keepAwake.get", "mcp.list", "mcp.resource.catalog", "meeting.capabilities",
  "meeting.list", "meeting.snapshot", "meeting.review", "monitoring.get", "notice.list", "provider.auth.list", "providerUsage.list",
  "telemetry.consent.get", "update.get", "usage.dashboard", "usage.report",
])

const retired = (row: Record<string, unknown>) => row.event === "close" || row.event === "carrierClose" || row.event === "socketError"

const cancelled = (row: Record<string, unknown>) => row.event === "cancel" || row.event === "lateResult"

function currentPage(row: Record<string, unknown>) {
  strict(row.stale === false && row.bytes === undefined && row.chunks === undefined, "Expected a current inline Session page")
}

export function verifyNetwork(scope: WideScope, trace: Trace, writes: readonly string[] = []) {
  const superseded = supersededPages(trace, scope.workspaceID)
  if (superseded.length) strict(superseded.length === 1 && writes.length === 1, "Only a single post-pin refresh may supersede a page")
  const opened = trace.filter(row => row.event === "open")
  strict(opened.length <= 1 && !trace.some(retired), "Unexpected socket retirement or second connection")
  const connection = opened[0]
  if (connection) {
    strict(Number.isSafeInteger(connection.generation) && decodeNumber(connection.generation) > 0)
    strict.equal(trace.find(row => row.event !== "http"), connection, "Traffic before the connection opened")
    strict(trace.every(row => row.event === "http" || row.generation === connection.generation), "Traffic from another connection")
    const operations = new Map<string, string>()
    const settled = new Set<string>()
    for (const row of trace) {
      if (row.event !== "request" && row.event !== "result") continue
      const key = decodeString(row.request)
      const operation = decodeString(row.operation)
      strict(key && operation)
      if (row.event === "request") {
        strict(!operations.has(key), `Reused request: ${operation}`)
        if (operation === "session.pin" || operation === "session.unpin") {
          strict.equal(operations.size, settled.size, "Pin action overtook an unsettled read")
        }
        operations.set(key, operation)
        continue
      }
      strict(operations.get(key) === operation && !settled.has(key), `Unmatched reply: ${operation}`)
      strict.equal(row.settlement, "COMPLETED", `Unsettled ${operation}`)
      strict(row.outcome === "success" || row.outcome === "error", `Missing outcome: ${operation}`)
      if (row.outcome === "success") strict(row.errorType === undefined && row.errorCode === undefined, "Contradictory reply")
      if (operation === "session.list" && row.outcome === "success" && writes.length) currentPage(row)
      settled.add(key)
    }
    strict.deepEqual([...operations].filter(([id]) => !settled.has(id) && id !== superseded[0]?.request)
      .map(([, operation]) => operation), [], "Unanswered operations")
  }
  strict([[],["session.pin"],["session.unpin"],["session.pin","session.unpin"]].some(allowed => allowed.length===writes.length && allowed.every((op,i)=>op===writes[i])),"Unexpected write contract")
  const observed: string[] = []
  const confirmedPins = new Set<string>()
  const track = `session/${scope.sessionID}/live`
  const live = trace.find(item => item.event === "subscribeOk" && item.track === track)
  let prior: Record<string, unknown> | undefined
  for (const row of trace) {
    if (row.event === "http") strict(["GET", "HEAD", "OPTIONS"].includes(decodeString(row.method)), "Unexpected HTTP write")
    if (row.event === "open") strict.equal(row.deviceID, scope.deviceID)
    if (row.event === "inventoryInvalidated") strict(connection && row.outgoing === false, "Invalid inventory signal")
    if (row.event === "fact") strict(!/^(?:session\.(?:input\.|step\.|tool\.|provider\.|prompt\.)|telemetry\.)/.test(decodeString(row.kind)), "Unexpected execution or telemetry change")
    if (row.event === "fact" && (row.kind === "session.pinned" || row.kind === "session.unpinned")) {
      const operation = row.kind === "session.pinned" ? "session.pin" : "session.unpin"
      strict(observed.at(-1) === operation && !confirmedPins.has(operation), "Unexpected or repeated pin event")
      strict.equal(row.track, track)
      strict.match(decodeString(row.seq), /^[1-9][0-9]*$/)
      strict(live && trace.indexOf(live) < trace.indexOf(row) && live.generation === row.generation && live.requestID === row.requestID, "Pin event on another subscription")
      confirmedPins.add(operation)
    }
    if (row.event !== "request") continue
    const op = remoteDescriptors.find(item => item.diagnosticName === row.operation)
    strict(op && op.roles.includes(PeerRole.REMOTE_CLIENT), "Unknown remote operation")
    const kinds = op.roleScopes.find(rule => rule.role === PeerRole.REMOTE_CLIENT)?.scopes ?? [op.scope]
    strict(kinds.some(kind => ScopeKind[kind].toLowerCase() === row.scope), `Wrong scope: ${op.diagnosticName}`)
    if (row.scope === "session" || row.scope === "form") strict.equal(row.sessionID, scope.sessionID)
    if (row.scope === "workspace" || row.workspaceID !== undefined) strict.equal(row.workspaceID, scope.workspaceID)
    if (row.operation === "usage.dashboard" || row.operation === "providerUsage.list")
      strict.equal(row.refresh, false, "Navigation requested a provider refresh")
    if (op.mutation === MutationClass.READ) strict(reads.has(op.diagnosticName), `Unexpected read: ${op.diagnosticName}`)
    if (op.mutation !== MutationClass.READ && row.operation !== "notice.subscribe") {
      strict.equal(row.scope, "session", "Only an explicit Session action is allowed")
      strict.equal(writes[observed.length], op.diagnosticName, "Unexpected write or delivery order")
      if (prior) {
        strict.equal(row.generation, prior.generation, "Write crossed a reconnect")
        strict(trace.indexOf(row)>trace.indexOf(prior), "Write preceded the preceding acknowledgement")
      }
      prior = completed(trace, row)
      observed.push(op.diagnosticName)
    }
  }
  strict.deepEqual(observed, writes, "Unexpected mutations")
  if (superseded.length) {
    strict(live && prior, "Missing live Session or confirmed action")
    const pages = trace.slice(trace.indexOf(prior) + 1).filter(row => row.event === "request" && row.operation === "session.list" && row.workspaceID === scope.workspaceID)
    strict.equal(pages[0]?.request, superseded[0]!.request, "Only the first post-pin page may be superseded")
    strict(pages.every(row => row.queryHash === superseded[0]!.queryHash), "Post-pin inventory changed query")
  }
  if (live && prior) {
    const tracks = trace.filter(row => row.event === "subscribe" || row.event === "subscribeOk")
    const selected = tracks.filter(row => row.track === track)
    const index = tracks.filter(row => row.track === "index")
    const action = trace.findIndex(row => row.event === "request" && row.operation === writes[0])
    strict(tracks.length === 4 && index[0]?.requestID !== live.requestID, "Repeated or extra pin subscription")
    for (const pair of [index, selected]) {
      strict(pair.length === 2 && pair[0]?.event === "subscribe" && pair[1]?.event === "subscribeOk" && pair[0].requestID === pair[1].requestID &&
        Number.isSafeInteger(pair[0].requestID) && decodeNumber(pair[0].requestID) > 0 && trace.indexOf(pair[1]) < action,
        "Missing original subscriptions before pinning")
    }
    strict.deepEqual([...confirmedPins], writes, "Missing live Session pin event")
    strict(!trace.some(row => ["publishDone", "subscribeError", "trackFailed", "unsubscribe"].includes(decodeString(row.event))), "Lost a track during the pin action")
    verifyRead(trace.slice(trace.indexOf(prior) + 1), "session.list", undefined, row => row.workspaceID === scope.workspaceID)
  }
  return superseded
}

export function verifyPinView(scope: WideScope, proof: Record<string, unknown>, operation: string) {
  strict(operation === "session.pin" || operation === "session.unpin")
  strict(!Object.hasOwn(proof, "confirmed"), "A capture cannot occupy the visit confirmation field")
  const check = (key: string, label: string) => {
    const view = decodeRecord(proof[key])
    const frame = decodeRecord(view.frame)
    verifyFrame(SCREEN_LIST[72]!, scope, frame, sizes[0])
    const controls = decodeArray(decodeRecord)(frame.controls).filter(row => row.inPage === true && (row.label === "Pin" || row.label === "Unpin"))
    const button = controls[0]
    strict(controls.length === 1 && button?.role === "BUTTON" && button.label === label && button.hit === true &&
      button.inView === true && button.disabled === false, "Expected one usable pin control for the selected Session")
    const image = decodeRecord(view.original)
    strict.equal(image.file, `${operation.slice("session.".length)}-${key}.png`)
    strict.match(decodeString(image.sha256), /^[0-9a-f]{64}$/)
    strict.deepEqual(image.viewport, frame.viewport)
  }
  if (operation === "session.unpin") check("reopened", "Unpin")
  check("settledView", operation === "session.pin" ? "Unpin" : "Pin")
}

export const usageReadyLimitMs = 60_000

export type UsageReadiness = {
  attempts: number
  elapsedMs: number
  succeeded: boolean
}

export type RecoveryBoundary = {
  kind: "restart" | "offline"
  offset: number
  usageReadiness?: UsageReadiness
}

export type UsageRecoveryRecord = {
  count: number
  msSinceRestart: number[]
  afterSuccess: number[]
  readyBy: "page" | "harness"
  readyMs: number | null
}

export function isUsageUnavailable(row: Record<string, unknown>) {
  return (
    row.event === "result"
    && row.operation === "session.usageReport"
    && row.outcome === "error"
    && row.settlement === "COMPLETED"
    && row.errorType === "ycoding.v5.InvalidRequestError"
    && row.errorCode === "InvalidRequestError"
    && row.usageFailure === "unavailable"
  )
}

export const recoveryReads = [
  "session.snapshot", "session.todo.list", "session.autonomy.get", "session.permission.list", "session.guardrail.request.list",
  "session.form.list", "session.guardrail.status", "session.pending.list", "session.usageReport",
]

function checkRestart(before: Trace, after: Trace, active: string[]) {
  const used = new Set(before.filter(row => row.event === "subscribe").map(row => decodeNumber(row.requestID)))
  const tracks = after.filter(row => !["http", "request", "result", "fact", "inventoryInvalidated"].includes(decodeString(row.event)))
  strict(tracks.every(row => active.includes(decodeString(row.track))), "Unexpected track during restart")
  for (const track of active) {
    const original = before.find(row => row.event === "subscribeOk" && row.track === track)
    const rows = tracks.filter(row => row.track === track)
    const end = rows[0]
    strict(original && end?.event === "publishDone" && end.requestID === original.requestID, "Expected the original track to end")
    strict(end.code === MOQ_PUBLISH_DONE_GOING_AWAY && end.reason === "agent-lost", "Unexpected track retirement")
    strict(rows.length >= 3 && rows.length % 2 === 1, "Missing resubscription or confirmation")
    for (let i = 1; i < rows.length; i += 2) {
      const subscribe = rows[i]!
      const reply = rows[i + 1]!
      const id = decodeNumber(subscribe.requestID)
      strict(subscribe.event === "subscribe" && Number.isSafeInteger(id) && id > 0 && !used.has(id), "Repeated or missing resubscription")
      used.add(id)
      strict.equal(reply.requestID, id, "Wrong subscription receipt")
      if (i + 2 === rows.length) {
        strict.equal(reply.event, "subscribeOk", "Did not recover the original track")
        continue
      }
      strict(reply.event === "subscribeError" && reply.code === MOQ_REQUEST_ERROR_DOES_NOT_EXIST &&
        (reply.reason === "agent-unavailable" || reply.reason === "agent-lost"), "Unexpected track refusal")
    }
  }
}

export function verifyRecovery(scope: WideScope, trace: Trace, boundary: RecoveryBoundary, active: string[]): UsageRecoveryRecord | undefined {
  strict(Number.isSafeInteger(boundary.offset) && boundary.offset > 0 && boundary.offset < trace.length)
  const before = trace.slice(0, boundary.offset)
  const after = trace.slice(boundary.offset)
  verifyNetwork(scope, before)
  checkReads("focus", scope, before, active)
  const generation = decodeNumber(before.find(row => row.event === "open")?.generation)
  if (boundary.kind === "offline") {
    strict.equal(boundary.usageReadiness, undefined, "Unexpected usage readiness outside restart")
    const close = after.findIndex(row => row.event === "close")
    strict(close === 0 || close === 1 && after[0]?.event === "socketError" && after[0].socketError === true, "No single offline socket retirement")
    strict(after.slice(0, close + 1).every(row => row.generation === generation), "Another socket retired")
    const current = after.slice(close + 1)
    strict.equal(current.find(row => row.event === "open")?.generation, generation + 1, "No new connection after offline")
    verifyNetwork(scope, current)
    checkReads("focus", scope, current, active)
  } else {
    strict.equal(boundary.kind, "restart")
    verifyNetwork(scope, trace)
    checkRestart(before, after, active)
  }
  const confirmed = after.findLastIndex(row => row.event === "subscribeOk" && row.track === `session/${scope.sessionID}/live`)
  strict(confirmed >= 0, "Missing current live subscription")
  const fresh = after.slice(confirmed + 1)
  if (boundary.kind === "offline") {
    for (const name of recoveryReads) verifyRead(fresh, name, scope.sessionID)
    strict.deepEqual(after.filter(row => row.event === "result" && row.outcome !== "success").map(row => row.operation), [], "Read failed during recovery")
    return undefined
  }
  for (const name of recoveryReads) if (name !== "session.usageReport") verifyRead(fresh, name, scope.sessionID)
  const firstSuccessIndex = after.findIndex(
    row => row.event === "result" && row.operation === "session.usageReport" && row.outcome === "success",
  )
  const failedAfter = after.filter(row => row.event === "result" && row.outcome !== "success")
  const nonUnavailable = failedAfter.filter(row => !isUsageUnavailable(row))
  strict.deepEqual(nonUnavailable.map(row => row.operation), [], "Read failed during recovery")
  const restartAt = after[0]?.atMs
  const msSinceRestart = failedAfter.map((row) => {
    if (restartAt === undefined && row.atMs === undefined) return 0
    const start = decodeNumber(restartAt)
    const at = decodeNumber(row.atMs)
    strict(Number.isFinite(start) && Number.isFinite(at) && at >= start, "Invalid restart timestamp for session.usageReport unavailable reply")
    return at - start
  })
  const afterSuccess = failedAfter.flatMap((row, idx) =>
    firstSuccessIndex >= 0 && after.indexOf(row) > firstSuccessIndex ? [msSinceRestart[idx]!] : [],
  )
  for (const ms of afterSuccess) {
    strict(ms <= usageReadyLimitMs,
      `session.usageReport became unavailable after succeeding (${ms} ms after restart, limit ${usageReadyLimitMs} ms)`)
  }
  const lastUsageReq = fresh.findLast(row => row.event === "request" && row.operation === "session.usageReport")
  strict(lastUsageReq && typeof lastUsageReq.request === "string" && typeof lastUsageReq.generation === "number", "Missing request: session.usageReport")
  strict.equal(lastUsageReq.sessionID, scope.sessionID)
  const lastUsageRes = fresh.findLast(row => row.event === "result" && row.generation === lastUsageReq.generation && row.request === lastUsageReq.request)
  strict(lastUsageRes, "Missing reply: session.usageReport")
  if (lastUsageRes.outcome === "success") {
    const ok = verifyRead(fresh, "session.usageReport", scope.sessionID)
    const readyMs = restartAt === undefined && ok.atMs === undefined ? null : decodeNumber(ok.atMs) - decodeNumber(restartAt)
    if (readyMs !== null) {
      strict(Number.isFinite(readyMs) && readyMs >= 0 && readyMs <= usageReadyLimitMs,
        `session.usageReport did not become ready within ${usageReadyLimitMs} ms after restart (${readyMs} ms)`)
    }
    return { count: failedAfter.length, msSinceRestart, afterSuccess, readyBy: "page", readyMs }
  }
  strict(isUsageUnavailable(lastUsageRes), "Read failed during recovery")
  const readiness = boundary.usageReadiness
  strict(readiness && readiness.succeeded,
    `session.usageReport remained unavailable after restart (count=${failedAfter.length}) and did not become ready within ${usageReadyLimitMs} ms`)
  strict(Number.isSafeInteger(readiness.attempts) && readiness.attempts >= 1, "Invalid usage readiness attempts")
  strict(typeof readiness.elapsedMs === "number" && Number.isFinite(readiness.elapsedMs) && readiness.elapsedMs >= 0 && readiness.elapsedMs <= usageReadyLimitMs,
    `session.usageReport did not become ready within ${usageReadyLimitMs} ms after restart (${readiness.elapsedMs} ms)`)
  return { count: failedAfter.length, msSinceRestart, afterSuccess, readyBy: "harness", readyMs: readiness.elapsedMs }
}

export function verifyRead(trace: Trace, operation: string, sessionID?: string, matches: (row: Record<string, unknown>) => boolean = () => true) {
  const request = trace.findLast(row => row.event === "request" && row.operation === operation && matches(row))
  strict(request && typeof request.request === "string" && typeof request.generation === "number", `Missing request: ${operation}`)
  if (sessionID) strict.equal(request.sessionID, sessionID)
  const connection = trace.findLast(row => row.event === "open" || retired(row))
  if (connection) strict(connection.event === "open" && connection.generation === request.generation && trace.indexOf(connection) < trace.indexOf(request), `Retired connection: ${operation}`)
  return completed(trace, request)
}

function completed(trace: Trace, request: Record<string, unknown>) {
  const operation = decodeString(request.operation)
  strict(decodeString(request.request).length > 0 && Number.isSafeInteger(request.generation) && decodeNumber(request.generation)>0)
  const matching = trace.filter(row => row.generation === request.generation && row.request === request.request)
  strict(!matching.some(cancelled), `Cancelled request: ${operation}`)
  strict.equal(matching.filter(row => row.event === "request").length, 1, `Reused request identity: ${operation}`)
  const results = matching.filter(row => row.event === "result")
  strict.equal(results.length, 1, `Missing or repeated reply: ${operation}`)
  const reply = results[0]!
  strict(trace.indexOf(reply) > trace.indexOf(request))
  strict.equal(reply.operation, operation)
  strict.equal(reply.settlement, "COMPLETED", `Unsettled ${operation}`)
  strict.equal(reply.outcome, "success", `Unsuccessful ${operation}`)
  strict(reply.errorType === undefined && reply.errorCode === undefined, "Contradictory reply")
  if (operation === "session.list") currentPage(reply)
  return reply
}

export function verifyScreenReads(id: number, scope: WideScope, trace: Trace) {
  const read = (name: string) => verifyRead(trace, name, name.startsWith("session.") ? scope.sessionID : undefined)
  if (id === 6 || id === 50) read("autonomyDefaults.get")
  if (id === 7 || (id >= 82 && id <= 86)) read("coordination.list")
  if ([5,8,9,11,13,39,40,110].includes(id)) read("session.subagent.list")
  if ([5,8,10,12,13,39,110].includes(id)) read("session.team.shell.list")
  if ([14,15,40,41].includes(id)) {
    read("session.compaction.list")
    read("session.usageReport")
  }
  if (id === 16 || id === 17) {
    read("usage.report")
    read("providerUsage.list")
  }
  if ([21,22,97,98].includes(id)) read("session.capturedChanges.list")
  if (id === 27 || id === 114) read("meeting.snapshot")
  if (meetings[id] || [28,29,30,46,56,57,112].includes(id)) read("meeting.capabilities")
  if ([31,32,33,43,48,108,116].includes(id)) read("session.interaction.status")
  if ([6,61,115].includes(id)) read("session.interaction.capabilities")
  if ([35,44,54,55,77,102,103,105,106].includes(id))
    verifyRead(trace,"catalog.get",scope.sessionID,row=>row.commandsOnly===false)
  if ([55,95,105].includes(id)) read("session.skills")
  if ([60,104].includes(id)) read("integration.switches.get")
  if ([60,107].includes(id)) read("dots.get")
  if ([62,111].includes(id)) read("update.get")
  if (id === 74) read("session.side-chat.list")
  if (id === 75) read("session.pending.list")
  if (id === 76) read("session.autonomy.get")
  if (id === 88 || id === 94) read("session.review.list")
  if (id === 96) verifyRead(trace,"fs.browse",undefined,row=>row.includeFiles===true)
  if ([101,109,110].includes(id)) read("monitoring.get")
  if ([102,103].includes(id)) read("provider.auth.list")
  if (id === 104) {
    read("mcp.list")
    read("mcp.resource.catalog")
  }
  if (id === 110 || id === 128) read("incident.report")
  if (id >= 117 && id <= 129) read("usage.dashboard")
}

export function verifyVisit(motion: Record<string, unknown>, failures: readonly string[]) {
  strict.deepEqual(failures, [], "A page resource failed")
  strict.deepEqual(motion.errors, [])
  const rows = decodeArray(decodeArray(value => value))
  const events = rows(motion.input)
  const clicks = events.filter(event => event[1] === "click")
  strict.equal(clicks.length, 1)
  const click = clicks[0]!
  strict.equal(click[3], true, "The destination must be opened by a trusted click")
  const time = decodeNumber(click[0])
  strict(events.some(row => row[1] === "pointerdown" && row[3] === true && decodeNumber(row[0]) <= time))
  strict(rows(motion.frames).some(([at,,,width,height,opacity]) => decodeNumber(at) >= time && decodeNumber(width) > 0 && decodeNumber(height) > 0 && decodeNumber(opacity) > 0), "Missing rendered destination after input")
}

const sha = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex")
export async function wideEvidence(build: string) {
  const csv = process.env.YCODING_WIDE_ACCEPTANCE
  strict(csv && isAbsolute(csv), "Supply the approved Acceptance.csv")
  const bytes = await readFile(csv)
  const reference = sha(bytes)
  strict.equal(reference, "e73956715e563c40f1e07c5f65bb8b34d0db3f852a12a6f599e90b4c6dba2fe6")
  const entries = bytes.toString("utf8").trim().split(/\r?\n/).slice(1).map(line => {
    const [id, group, name] = line.split(",", 3)
    return { number: Number(id), group: decodeString(group), name: decodeString(name) }
  })
  strict.equal(entries.length, 135)
  strict.equal(SCREEN_GROUPS.length, 19)
  strict.deepEqual(entries, SCREEN_GROUPS.flatMap(group => group.items.map(row => ({ ...row, group: group.title }))))
  const directory = join(tmpdir(), "wide")
  await mkdir(directory, { mode: 0o700 })
  const record = async (name: string, data: unknown) => {
    strict.match(name, /^[a-zA-Z0-9-]+$/)
    const path = join(directory, name + ".json")
    const body = JSON.stringify({ build, data }, null, 2) + "\n"
    await writeFile(path, body, { mode: 0o600, flag: "wx" })
    strict.equal(await readFile(path, "utf8"), body)
  }
  const capture = async (page: Page, name: string) => {
    strict.match(name, /^[a-zA-Z0-9-]+$/)
    strict.equal(await page.evaluate(`!document.querySelector('[data-enrollment-code], #new-access-key, input[type=password]:not(:placeholder-shown)')`), true, "Sensitive controls present")
    const png = Buffer.from(await page.screenshot(), "base64")
    strict.equal(png.subarray(0, 8).toString("hex"), "89504e470d0a1a0a")
    strict.equal(png.subarray(12, 16).toString("ascii"), "IHDR")
    const [w,h,dpr] = await page.evaluate("[innerWidth,innerHeight,devicePixelRatio]",decodeArray(decodeNumber))
    strict.deepEqual([png.readUInt32BE(16),png.readUInt32BE(20)], [w! * dpr!,h! * dpr!])
    const file = name + ".png"
    await writeFile(join(directory,file),png,{ mode: 0o600,flag: "wx" })
    strict.equal(sha(await readFile(join(directory,file))),sha(png))
    return { file, sha256: sha(png), viewport: [w,h,dpr] }
  }
  await record("inventory", { reference, entries, sizes })
  return { entries, capture, record, directory }
}
