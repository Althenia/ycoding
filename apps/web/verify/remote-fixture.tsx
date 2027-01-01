/**
 * Verification fixture for the remote workspace.
 *
 * It is built only when `YCODING_WEB_VERIFY=1`, never in a production build, and
 * it is visibly labelled in the page. The store, projection, and components are
 * the real ones; only the relay transport and the account HTTP client are
 * synthetic, so browser checks of layout, streaming, requests, and reconnect can
 * run without a hosted relay or credentials.
 */
import { accountedTask } from "../test/usage-fixture"
import { render } from "solid-js/web"
import { Show, onMount } from "solid-js"
import { ThemeProvider } from "../src/theme/theme-store"
import { App } from "../src/app"
import { pwaInstall } from "../src/pwa/install"
import { readAutonomyMode, type AutonomyMode, type AutonomyModes } from "../src/remote/autonomy"
import { createRemoteStore, type RemoteStore } from "../src/remote/store"
import { createSessionView } from "../src/remote/projection"
import { remoteKeys } from "../src/remote/queries"
import { createRemoteTransport } from "../src/remote/transport"
import { prepareRemoteRequest } from "../src/remote/wire"
import { OFFICE_PREFERENCES_KEY, WORKSPACE_PRESENTATION_KEY } from "../src/remote/office/storage"
import type { RemoteHttp, RemoteHttpResult } from "../src/remote/http"
import type {
  RemoteRequestOutcome,
  RemoteTransport,
  RemoteTransportHandlers,
  RemoteTransportStatus,
} from "../src/remote/transport"
import { RemoteLimits, isRemoteLatencySample, noticePageValue, noticeSequence, type RemoteCapturedChangesPage, type RemoteDeviceInfo, type RemoteErrorCode, type RemoteLatencySample, type RemoteNotice, type RemoteNoticeFrame, type PendingEnrollment } from "@ycoding-ai/remote"
import { remoteScenario, type WireSession } from "./remote-scenarios"
import { createProviderAuthFixture } from "./provider-auth-fixture"
import { ATELIER_VIEW_KEY } from "../src/remote/ui/atelier-view"
import type { FormAssessment } from "../src/remote/presentation/contracts"
import { noResend } from "../test/transport-fence"
import { voiceFixture } from "./voice-fixture"
import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/styles/site.css"
import "../src/styles/docs.css"
import "../src/styles/remote.css"
import "../src/styles/workbench.css"
import "./remote-fixture.css"

function fixtureTaskCost(sessionID: string, variant: string) {
  const task = accountedTask(sessionID, 0.25, 20)
  if (variant === "partial") return { ...task, status: "so-far" as const, attribution: "partial" as const, total: { ...task.total, cost: { known: 0.25, pricedRequests: 1, unpricedRequests: 1, provenance: "recorded" as const } } }
  if (variant === "unreported") return { ...task, total: { ...task.total, cost: { pricedRequests: 0, unpricedRequests: 1 } } }
  return task
}


const model = { id: "gpt-6", providerID: "openai" } as const
const sessionID = "ses_fixture"
/** Recent timestamps keep fixture screenshots readable. */
const ago = (minutes: number) => Date.now() - minutes * 60_000

function ok<T>(value: T): RemoteHttpResult<T> {
  return { ok: true, value }
}

let devices: readonly RemoteDeviceInfo[] = [
  { id: "dev_studio", name: "Studio Mac", createdAt: 1, lastSeenAt: Date.now() - 60_000, status: "active", online: true as const },
  { id: "dev_laptop", name: "Laptop", createdAt: 2, status: "active", online: true as const },
]

const accountParams = new URLSearchParams(window.location.search)
const voice = accountParams.has("voiceFixture") ? voiceFixture() : undefined
if (voice) Object.assign(window, { voiceFixture: voice.api })
const paletteAcceptance = accountParams.get("paletteAcceptance") === "1"
let voiceReadinessMode = accountParams.get("voiceReadiness") ?? "ready"
const capabilityReads: string[] = []
Object.assign(window, { remoteVoiceReadiness: (mode: string) => { voiceReadinessMode = mode }, remoteCapabilityReads: () => capabilityReads.length })
const acceptanceReadModes = new Map<string, "held" | "failed" | "unknown">()
const acceptanceReadWaiters = new Map<string, (() => void)[]>()
if (paletteAcceptance && accountParams.get("acceptanceWorkspace") === "held") acceptanceReadModes.set("workspace.list", "held")
if (paletteAcceptance && accountParams.get("acceptanceSession") === "held") acceptanceReadModes.set("session.list", "held")
const projectCards = accountParams.get("projectCards") === "1"
const ledger = accountParams.get("ledger") === "1"
const ledgerTyping = accountParams.get("typing") !== "0"
const ledgerDirectory = "/Users/alex/ycoding"
let telemetryConsentEnabled = accountParams.get("telemetryConsent") !== "undecided"
const requestLatencyMs = Number(accountParams.get("latency") ?? 0)
const formListFault = { remaining: Number(accountParams.get("formListFaults") ?? 0), kind: accountParams.get("formListFault") ?? "request-limit" }
const questionHidden = { value: accountParams.get("questionHidden") === "1" }
Object.assign(window, { remoteRevealQuestion: () => { questionHidden.value = false } })
Object.assign(window, { remoteFormListFault: (remaining: number, kind = "request-limit") => Object.assign(formListFault, { remaining, kind }) })
const fixtureGrades = [
  { choice: "approve_all", confidence: 0.934567, evidence: "All targets were checked; <img src=x onerror=alert(1)> is literal evidence." },
  { choice: "approve", confidence: 0.81, evidence: "This action has bounded scope." },
  { choice: "reject", confidence: 0.07, evidence: "No blocking evidence was found." },
  { choice: "escalate", confidence: 0.61, evidence: "Confirm the remaining scope. " + "x".repeat(471) },
]
let dashboardCalls = 0
let dashboardPreparingUntil: number | undefined
const scenarioFault: { mode?: "failed" | "unknown" } = {}
;(window as typeof window & { remoteScenarioFault?: (mode: "failed" | "unknown") => void }).remoteScenarioFault = (mode) => { scenarioFault.mode = mode }
let mcpServers: ReadonlyArray<{ readonly name: string; readonly status: { readonly status: string; readonly error?: string } }> = []
const requestLog: { readonly at: number; readonly operation: string; readonly input?: unknown }[] = []
Object.assign(window, { requestLog })
const childSnapshotReads: { readonly sessionID: string; readonly input?: unknown }[] = []
Object.assign(window, { childSnapshotReads })
const descendantListReads: { readonly sessionID: string; readonly input?: unknown }[] = []
Object.assign(window, { descendantListReads })
const deviceRequests: { readonly deviceID: string; readonly operation: string; readonly sessionID?: string; readonly sent?: boolean }[] = []
Object.assign(window, { remoteDeviceRequests: deviceRequests })
const attachmentGate = Promise.withResolvers<void>()
Object.assign(window, { remoteReleaseAttachments: () => attachmentGate.resolve() })
let inventoryHeld = accountParams.get("inventoryGate") === "1"
const inventoryWaiters: (() => void)[] = []
Object.assign(window, { remoteReleaseInventory: () => { inventoryHeld = false; inventoryWaiters.splice(0).forEach((release) => release()) } })
const sessionView = accountParams.get("sessionView")
if (sessionView !== "keep") window.localStorage.setItem(ATELIER_VIEW_KEY, sessionView === "board" || sessionView === "timeline" ? sessionView : "focus")
if (accountParams.get("workbench") !== "keep") Object.keys(window.localStorage).filter((key) => key.startsWith("ycoding.workbench")).forEach((key) => window.localStorage.removeItem(key))
if (accountParams.get("presentation") !== "keep") {
  window.localStorage.setItem(WORKSPACE_PRESENTATION_KEY, accountParams.get("presentation") === "office" ? "office" : "conversation")
  window.localStorage.removeItem(OFFICE_PREFERENCES_KEY)
}
const relayURL = accountParams.get("relay")
const relayAddress = relayURL === null ? undefined : new URL(relayURL)
if (relayAddress !== undefined && (relayAddress.protocol !== "ws:" || relayAddress.hostname !== "127.0.0.1")) throw new Error("Verification relay must be loopback")
const remoteScenarioData = remoteScenario(accountParams)
const noTeam = accountParams.get("team") === "none"
const parity = remoteScenarioData?.name === "connected-evidence" ? accountParams.get("parity") : undefined
const roster = [
  { sessionID, title: "Coordinate the v0.16 release", state: "running" },
  { sessionID: "ses_relay", title: "Harden relay reconnect backoff", state: "waiting" },
  { sessionID: "ses_carrier", title: "Keep the original cursor while the transport reconnects and newer replies arrive", state: "running" },
  { sessionID: "ses_notes", title: "Document the release checks and summarize the remaining compatibility notes", state: "idle" },
  { sessionID: "ses_bundle", title: "Verify the signed bundle", state: "failed" },
]
/** `?account=pending|signedout|unavailable` plus `?accountDelay=<ms>` for a slow answer. */
const accountMode = remoteScenarioData?.account ?? accountParams.get("account") ?? "ok"
const accountDelayMs = Number(accountParams.get("accountDelay") ?? 0)
/** `?connection=offline` selects a signed-in device whose open relay has no local agent. */
const connectionMode = remoteScenarioData?.connection ?? accountParams.get("connection") ?? "open"
let sessionInventoryOffline = false
/** `?form=all` adds every native field kind for browser verification. */
const formMode = accountParams.get("form") ?? "question"
const conflictingSkills = ["1", "wrapped"].includes(accountParams.get("skillConflict") ?? "")
/** Delays native Form settlement so the browser can observe disabled duplicate controls. */
const formDelayMs = Number(accountParams.get("formDelay") ?? 0)
const pushDelivered = accountParams.get("push") === "delivered"
/** `?formOutcome=unknown` leaves the native Form mutation unresolved without replay. */
const formOutcome = accountParams.get("formOutcome")
const promptOutcome = accountParams.get("promptOutcome")
const goalGate = accountParams.get("goalGate") === "1"
let releaseGoal: ((result: "ok" | "failed" | "unknown") => void) | undefined
;(window as typeof window & { remoteReleaseGoal?: (result: "ok" | "failed" | "unknown") => void }).remoteReleaseGoal = (result) => releaseGoal?.(result)
const heldPrompts: ((result: "ok" | "failed" | "unknown") => void)[] = []
const scriptedReplies: string[] = []
const heldSessionLists: (() => void)[] = []
let sessionListsHeld = true
Object.assign(window, { remotePendingSessionLists: () => heldSessionLists.length, remoteHoldSessionLists: () => { sessionListsHeld = true }, remoteReleaseSessionList: () => { sessionListsHeld = false; heldSessionLists.splice(0).forEach((release) => release()) } })
;(window as typeof window & { remoteReleasePrompt?: (result?: "ok" | "failed" | "unknown") => void }).remoteReleasePrompt = (result = "ok") => heldPrompts.shift()?.(result)
const deviceMode = accountParams.get("devices")
const emptyBackend = remoteScenarioData?.emptyBackend ?? accountParams.get("sessions") === "empty"
const fixtureTheme = accountParams.get("theme") ?? remoteScenarioData?.theme
if (fixtureTheme !== undefined) localStorage.setItem("ycoding.theme", fixtureTheme)
if (remoteScenarioData !== undefined) devices = remoteScenarioData.devices
if (ledger) devices = [{ id: "dev_studio", name: "This Mac", createdAt: 1, lastSeenAt: Date.now(), status: "active", online: true as const }]
const machineName = accountParams.get("machineName")
if (machineName !== null) devices = devices.map((device, index) => index === 0 ? { ...device, name: machineName } : device)
const machineAlias = accountParams.get("machineAlias")
if (machineAlias !== null) devices = devices.map((device, index) => index === 0 ? { ...device, alias: machineAlias } : device)
if (deviceMode === "none") devices = []
if (deviceMode === "offline") devices = devices.map((device) => ({ ...device, online: false }))
if (deviceMode === "revoked") devices = devices.map((device) => ({ ...device, status: "revoked", online: false }))
const distinctMachines = accountParams.get("machines") === "distinct"
if (distinctMachines) {
  const laptop = accountParams.get("laptop")
  devices = [...devices.flatMap((device) => device.id !== "dev_laptop" ? [device] : laptop === "unlisted" ? [] : laptop === "offline" ? [{ ...device, online: false }] : [device]),
    { id: "dev_retired", name: "Retired Mac", createdAt: 3, status: "revoked", online: false, revokedAt: Date.now() - 86_400_000 },
    { id: "dev_asleep", name: "Sleeping Mac", createdAt: 4, status: "active", online: false }]
  window.localStorage.setItem("ycoding.remote.machine", "dev_studio")
  Object.assign(window, { remoteBringLaptopOnline: () => {
    devices = [...devices.filter((device) => device.id !== "dev_laptop"), { id: "dev_laptop", name: "Laptop", createdAt: 2, status: "active", online: true }]
  } })
}
if (accountParams.get("deviceCleanup") === "two") devices = [...devices, {
  id: "dev_backup", name: "Backup Mac", createdAt: 4, status: "revoked", online: false, revokedAt: Date.now() - 86_400_000,
}]

const cleanupRequests: string[] = []
let cleanupFailed = false
const originalFetch = window.fetch.bind(window)
window.fetch = Object.assign(async (input: RequestInfo | URL, init?: RequestInit) => {
  const pathname = new URL(input instanceof Request ? input.url : String(input), window.location.origin).pathname
  if (init?.method === "DELETE" && pathname.startsWith("/api/devices/")) {
    const id = pathname.slice("/api/devices/".length)
    cleanupRequests.push(id === "revoked" ? "all" : id)
    if (accountParams.get("deviceCleanupFailure") === "once" && !cleanupFailed) {
      cleanupFailed = true
      return Response.json({ error: { message: "Device cleanup is unavailable" } }, { status: 503 })
    }
    devices = devices.filter((device) => device.status !== "revoked" || id !== "revoked" && device.id !== id)
    return new Response(null, { status: 204 })
  }
  return originalFetch(input, init)
}, { preconnect: () => {} })
Object.assign(window, { remoteCleanupReport: () => cleanupRequests })

let accountReads = 0
const staleAccountReads = Number(accountParams.get("staleDevices") ?? 0)
const aliasRequests: { readonly deviceID: string; readonly alias: string | null }[] = []
Object.assign(window, { remoteAliasReport: () => ({ requests: aliasRequests, devices }) })
const enrollmentRequests: string[] = []
const enrollmentStore = accountParams.get("enrollmentStore")
let localEnrollments: readonly PendingEnrollment[] = []
const pendingEnrollments = (): readonly PendingEnrollment[] =>
  enrollmentStore === null ? localEnrollments : JSON.parse(window.localStorage.getItem(`fixture.enrollments.${enrollmentStore}`) ?? "[]")
const savePendingEnrollments = (next: readonly PendingEnrollment[]) => {
  localEnrollments = next
  if (enrollmentStore !== null) window.localStorage.setItem(`fixture.enrollments.${enrollmentStore}`, JSON.stringify(next))
}
const usedEnrollment = (enrollmentID: string) => {
  savePendingEnrollments(pendingEnrollments().filter((entry) => entry.enrollmentID !== enrollmentID))
  return { ok: false, status: 409, kind: "http", message: "Enrollment code was already used" } as const
}
let enrollmentReadsFail = accountParams.get("enrollmentRead") === "failed"
Object.assign(window, {
  remoteEnrollmentReport: () => enrollmentRequests,
  remoteAllowEnrollmentReads: () => { enrollmentReadsFail = false },
})
const syntheticHttp: RemoteHttp = {
  me: async () => {
    accountReads++
    if (accountReads > 1 && accountParams.get("accountRefresh") === "failed") return { ok: false, status: 503, message: "Synthetic account refresh failed", kind: "http" }
    if (accountDelayMs > 0) await new Promise((resolve) => setTimeout(resolve, accountDelayMs))
    if (accountMode === "pending") return new Promise<never>(() => {})
    if (accountMode === "signedout") return { ok: false, status: 401, message: "unauthorized", kind: "http" }
    if (accountMode === "unavailable")
      return { ok: false, status: 200, message: "The response was not an API document", kind: "unexpected-body" }
    return ok({ user: { id: remoteScenarioData?.accountID ?? "user_fixture" }, session: { expiresAt: Date.now() + 86_400_000 }, devices: accountReads <= staleAccountReads ? devices.map((device) => ({ ...device, online: false })) : devices })
  },
  devices: async () => ok(devices),
  setDeviceAlias: async (deviceID, alias) => {
    aliasRequests.push({ deviceID, alias })
    if (accountParams.get("aliasFailure") === "1") return { ok: false, status: 503, kind: "http", message: "Machine name could not be saved" }
    devices = devices.map((device) => device.id === deviceID ? { ...device, alias } : device)
    return ok({ deviceID, alias })
  },
  enrollments: async () => enrollmentReadsFail
    ? { ok: false, status: 503, kind: "http", message: "Synthetic enrollment read failed" }
    : ok(pendingEnrollments()),
  createEnrollment: async (replaces) => {
    if (replaces !== undefined && accountParams.get("enrollment") === "used") return usedEnrollment(replaces)
    enrollmentRequests.push(replaces === undefined ? "create" : `replace ${replaces}`)
    const issued = enrollmentRequests.length
    const enrollmentID = enrollmentStore === null
      ? `enr_fixture_${String(issued).padStart(8, "0")}`
      : `enr_${crypto.randomUUID().replaceAll("-", "").slice(0, 16)}`
    const expiresAt = Date.now() + 600_000
    savePendingEnrollments([{ enrollmentID, createdAt: Date.now(), expiresAt }, ...pendingEnrollments().filter((entry) => entry.enrollmentID !== replaces)])
    return ok({ enrollmentID, code: issued === 1 ? "AAAA-BBBB-CCCC-DDDD-EEEE" : "FFFF-GGGG-HHHH-JJJJ-KKKK", expiresAt })
  },
  revokeEnrollment: async (enrollmentID) => {
    if (accountParams.get("enrollment") === "used") return usedEnrollment(enrollmentID)
    enrollmentRequests.push(`revoke ${enrollmentID}`)
    savePendingEnrollments(pendingEnrollments().filter((entry) => entry.enrollmentID !== enrollmentID))
    return ok(undefined)
  },
  revokeDevice: async (deviceID) => {
    devices = devices.map((device) =>
      device.id === deviceID ? { ...device, status: "revoked", revokedAt: Date.now() } : device,
    )
    return ok(undefined)
  },
  removeRevokedDevices: async () => ok(undefined),
  logout: async () => ok(undefined),
}

const acceptedPreview = accountParams.get("acceptedPreview") === "1"
const teamSize = accountParams.get("team") === "five" ? 5 : accountParams.get("team") === "four" ? 4 : accountParams.get("team") === "two" ? 2 : 1
const defaultSessions: readonly WireSession[] = [
  { id: sessionID, title: "Stream remote output safely", projectID: "prj_remote", location: { directory: "/workspace/ycoding" }, agent: "god", model, time: { created: ago(42), updated: ago(1), ...(acceptedPreview ? { pinned: ago(5) } : {}) }, running: !acceptedPreview },
  ...(acceptedPreview ? [{ id: "ses_running", title: "Verify provider auth fallback", projectID: "prj_remote", location: { directory: "/workspace/ycoding" }, agent: "god", model, time: { created: ago(15), updated: ago(1), ...(accountParams.has("priorityPins") ? { pinned: ago(5) } : {}) }, running: true }] : []),
  ...(accountParams.has("priorityPins") ? [{ id: "ses_idle_pinned", title: "Pinned idle", projectID: "prj_remote", location: { directory: "/workspace/ycoding" }, agent: "god", model, time: { created: ago(20), updated: ago(2), pinned: ago(5) } }] : []),
  { id: "ses_archived", title: "Archived: release notes", time: { created: ago(300), updated: ago(280), archived: ago(280) } },
  { id: "ses_child", title: "Child: fix flaky suite", parentID: sessionID, time: { created: ago(30), updated: ago(4) } },
  ...(accountParams.get("team") === "office-large-family" ? Array.from({ length: 5 }, (_, index) => ({
    id: `ses_office_child_${index + 2}`, title: `Office child ${index + 2}`, parentID: sessionID, time: { created: ago(25 - index), updated: ago(3) },
  })) : []),
  ...(teamSize >= 2 ? [{ id: "ses_second", title: "Child: inspect source", parentID: sessionID, time: { created: ago(20), updated: ago(2) } }] : []),
  ...(teamSize >= 4 ? [{ id: "ses_third", title: "Child: mock socket drops", parentID: sessionID, time: { created: ago(18), updated: ago(1) } }, { id: "ses_fourth", title: "Child: verify jitter", parentID: sessionID, time: { created: ago(16), updated: ago(1) } }] : []),
  ...(teamSize === 5 ? [{ id: "ses_fifth", title: "Child: sync documentation", parentID: sessionID, time: { created: ago(14), updated: ago(2) } }] : []),
  ...(accountParams.get("team") === "two" ? [{ id: "ses_btw", title: "Side question", parentID: sessionID, agent: "btw", time: { created: ago(19), updated: ago(2) } }] : []),
]
const ledgerModel = { providerID: "anthropic", id: "claude-opus-5-5", variant: "high" }
const ledgerSession = (id: string, title: string, minutes: number, running = false): WireSession => ({ id, title, projectID: "prj_ledger", location: { directory: ledgerDirectory }, agent: "build", model: ledgerModel, time: { created: ago(minutes + 60), updated: ago(minutes), active: ago(minutes) }, running })
const ledgerSessions: readonly WireSession[] = [
  ledgerSession(sessionID, "Web transcript polish", 1, ledgerTyping),
  ledgerSession("ses_ledger_waiting", "Desktop local candidate", 4),
  ledgerSession("ses_ledger_failed", "Relay rate-limit fix", 9),
  ledgerSession("ses_ledger_usage", "Usage quota forecast", 12, true),
  ledgerSession("ses_ledger_awake", "Keep-awake setup", 55),
  ledgerSession("ses_ledger_settings", "Settings machine row", 130),
  ledgerSession("ses_ledger_changelog", "Changelog November", 1_500),
]
let sessions: readonly WireSession[] = [...(ledger ? ledgerSessions : remoteScenarioData?.sessions ?? defaultSessions), ...(ledger && teamSize >= 4 ? defaultSessions.filter(item => "parentID" in item && item.parentID === sessionID) : []), ...(accountParams.get("masterInput") === "1" ? [{ id: "ses_master", title: "Release master", projectID: "prj_remote", location: { directory: "/workspace/ycoding" }, agent: "god", model, time: { created: ago(50), updated: ago(1) } }] : []), ...(accountParams.has("carouselFamily") ? [{
  id: "ses_postgres_child", title: "Inspect Postgres indexes", parentID: "ses_postgres", projectID: "project-auth",
  location: { directory: "/workspace/db-pruner" }, time: { created: ago(15), updated: ago(2) }, running: true,
}] : [])]
const inventoryCount = Math.min(15_000, Math.max(0, Number(accountParams.get("inventoryCount") ?? 0) || 0))
if (paletteAcceptance && accountParams.get("acceptanceLongTitles") === "1") sessions = sessions.map((session, index) => ({ ...session, title: `Synthetic Session ${index + 1}: ${"long-unbroken-title-".repeat(24)}` }))
if (accountParams.get("unnamed") === "1") sessions = sessions.map((session) => session.id === sessionID ? { ...session, title: "New session - 2026-12-26T06:20:00.000Z" } : session)
const inventoryPageRows = Math.min(400, Math.max(0, Number(accountParams.get("pageRows") ?? 0) || 0))
const sessionListDelayMs = Number(accountParams.get("sessionListDelay") ?? 0)
let statusRunning = new Set(inventoryCount > 0 ? ["ses_inventory_14000"] : sessions.filter((session) => session.running).map((session) =>
  "parentID" in session && typeof session.parentID === "string" ? session.parentID : session.id))
let statusAttention = ledger ? new Set(["ses_ledger_waiting"]) : remoteScenarioData?.attention === undefined ? undefined : new Set(remoteScenarioData.attention)
let statusFailed = new Set<string>(ledger ? ["ses_ledger_failed"] : [])
let statusLost = new Set<string>()

const longOutput = Array.from({ length: 60 }, (_, index) => `line ${index + 1}: bun test test/remote-sync.test.ts --filter case-${index}`).join("\n")

/**
 * Device-side capture for the paging check: three byte pages, the second one carrying
 * multi-byte characters so the client must keep byte cursors rather than character
 * offsets. The fixture server below serves exactly one page per request, like the device.
 */
const pagedCapturePages = [
  `${Array.from({ length: 30 }, (_, index) => `line ${index + 1}: compiled module ${index}.ts`).join("\n")}\n`,
  "λ unicode · page two arrived from the device\n",
  "final line\n",
]
const pagedCaptureCursors = pagedCapturePages.reduce(
  (cursors, page) => [...cursors, cursors[cursors.length - 1]! + new TextEncoder().encode(page).length],
  [0],
)
const liveCapture = "ready\n"
const backgroundCapture = "watching for changes…\n"
const byteLength = (text: string) => new TextEncoder().encode(text).length

/**
 * The production 320px case: one token with no space, hyphen, or slash, so the browser
 * finds no break opportunity in a command, its output, or a tool input.
 */
const unbrokenCommand = `printf REMOTE_DENIAL_MUST_NOT_RUN_${"0123456789abcdef".repeat(8)}`

const defaultMessages = [
  { id: "msg_user", type: "user", text: "Refactor the session sync and run the targeted tests.", time: { created: ago(40), consumed: ago(39) } },
  {
    id: "msg_assistant",
    type: "assistant",
    agent: "god",
    model,
    content: [
      { type: "text", text: "I will protect finalized text against delayed fragments, then run the tests." },
      { type: "reasoning", text: "Snapshot history is durable; only started/ended boundaries are projected." },
      {
        type: "tool",
        id: "call_read",
        name: "read",
        executed: true,
        state: { status: "completed", input: { path: "src/remote/store.ts" }, content: [{ type: "text", text: "export function createRemoteStore(…)" }] },
        time: { created: ago(38), ran: ago(38), completed: ago(37) },
      },
      {
        type: "tool",
        id: "call_shell",
        name: "shell",
        executed: true,
        state: { status: "completed", input: { command: "bun test test/remote-sync.test.ts" }, content: [], time: { created: ago(36), ran: ago(36), completed: ago(6) } },
      },
      {
        type: "tool",
        id: "call_watch",
        name: "shell",
        executed: true,
        state: {
          status: "completed",
          input: { command: "bun test --watch", background: true },
          content: [{ type: "text", text: "The command was moved to the background." }],
          structured: { shellID: "sh_bg", truncated: false, status: "running" },
          time: { created: ago(35), ran: ago(35), completed: ago(34) },
        },
      },
    ],
    time: { created: ago(38), completed: ago(5) },
  },
  {
    id: "msg_assistant_2",
    type: "assistant",
    agent: "god",
    model,
    content: [{ type: "text", text: "Fifteen sync cases pass. Awaiting your decision on the approval requests." }],
    time: { created: ago(5), completed: ago(4) },
  },
  {
    id: "msg_assistant_denial",
    type: "assistant",
    agent: "god",
    model,
    content: [
      {
        type: "text",
        text: "The denial probe must not run, so I recorded the unbroken command instead of executing it.",
      },
      {
        type: "tool",
        id: "call_denial",
        name: "shell",
        executed: true,
        state: {
          status: "completed",
          input: { command: unbrokenCommand },
          content: [{ type: "text", text: unbrokenCommand }],
          time: { created: ago(3), ran: ago(3), completed: ago(3) },
        },
      },
    ],
    time: { created: ago(3), completed: ago(2) },
  },
  {
    id: "msg_shell",
    type: "shell",
    shellID: "sh_fixture",
    command: "bun test test/remote-sync.test.ts",
    status: "exited",
    exit: 0,
    output: { output: longOutput, cursor: longOutput.length, size: longOutput.length },
    time: { created: ago(36), completed: ago(6) },
  },
  {
    id: "msg_shell_paged",
    type: "shell",
    shellID: "sh_paged",
    command: "bun test --verbose",
    status: "exited",
    exit: 0,
    output: {
      output: pagedCapturePages[0],
      cursor: pagedCaptureCursors[1],
      size: pagedCaptureCursors[3],
      truncated: false,
    },
    time: { created: ago(30), completed: ago(20) },
  },
  {
    id: "msg_shell_live",
    type: "shell",
    shellID: "sh_live",
    command: "bun run dev",
    status: "running",
    time: { created: ago(1) },
  },
  {
    id: "msg_shell_error",
    type: "shell",
    shellID: "sh_error",
    command: "git push --force",
    status: "exited",
    exit: 1,
    output: { output: "rejected\n", cursor: 9, size: 40, truncated: false },
    time: { created: ago(4), completed: ago(3) },
  },
  {
    id: "msg_shell_denial",
    type: "shell",
    shellID: "sh_denial",
    command: unbrokenCommand,
    status: "exited",
    exit: 1,
    output: { output: unbrokenCommand, cursor: unbrokenCommand.length, size: unbrokenCommand.length },
    time: { created: ago(2), completed: ago(1) },
  },
  {
    id: "msg_system_denial",
    type: "system",
    text: `Guardrail review rejected: ${unbrokenCommand}`,
    time: { created: ago(2) },
  },
  {
    id: "msg_reasoning_denial",
    type: "assistant",
    agent: "god",
    model,
    content: [{ type: "reasoning", text: `The review rejected ${unbrokenCommand}, so nothing runs.` }],
    time: { created: ago(2), completed: ago(2) },
  },
  {
    id: "msg_assistant_error_denial",
    type: "assistant",
    agent: "god",
    model,
    error: { message: `Denied: ${unbrokenCommand}` },
    content: [],
    time: { created: ago(2), completed: ago(2) },
  },
  {
    id: "msg_assistant_tool_error_denial",
    type: "assistant",
    agent: "god",
    model,
    content: [
      {
        type: "tool",
        id: "call_denied",
        name: "shell",
        executed: false,
        state: {
          status: "error",
          input: { command: unbrokenCommand },
          content: [{ type: "image", mimeType: unbrokenCommand }],
          error: { message: `Denied by review: ${unbrokenCommand}` },
          time: { created: ago(2), ran: ago(2), completed: ago(2) },
        },
      },
    ],
    time: { created: ago(2), completed: ago(2) },
  },
]
const transcriptProbe = accountParams.get("transcriptProbe") === "1"
const responseProbe = accountParams.get("responseProbe") === "1"
const childQuestion = accountParams.get("childQuestion") === "1"
const questionFlow = accountParams.get("questionFlow") === "1"
let questionAssessment: FormAssessment | undefined = accountParams.get("questionGrades") === "1" ? {
  mode: "auto", sourceSessionID: sessionID,
  fields: [{ key: "q0", status: "pending", reason: "Answers Auto is assessing the options." }],
} : undefined
let childQuestionAnswered = false
let releaseChildAnswer: (() => void) | undefined
Object.assign(window, { remoteReleaseChildAnswer: () => releaseChildAnswer?.() })
let probeText = remoteScenarioData?.name === "connected-evidence" ? "" : "## Stable heading\n\nParagraph before streaming.\n\n```ts\nconst pending = 1"
let messages: readonly unknown[] = acceptedPreview ? [
  { id: "msg_user", type: "user", text: "Refactor the session sync and run the targeted tests.", time: { created: ago(40), consumed: ago(39) } },
  { id: "msg_assistant", type: "assistant", agent: "god", model, content: [{ type: "text", text: "Updated the session sync and verified the targeted tests." }], tokens: { input: 24_000, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, diagnostics: { contextLimit: 128_000, contextBreakdown: { system: 3_200, tools: 4_800, user: 2_400, assistant: 4_600, reasoning: 3_000, toolCalls: 5_200, other: 800 } }, time: { created: ago(38), completed: ago(5) } },
] : transcriptProbe ? [...Array.from({ length: 12 }, (_, index) => [
    { id: `probe_prompt_${index}`, type: "user", text: `Investigate part ${index}`, time: { created: index * 2 + 1, consumed: index * 2 + 2 } },
    { id: `probe_reply_${index}`, type: "assistant", agent: "god", model, content: [{ type: "text", text: `## Part ${index}\n\n${"Verified content remains in place. ".repeat(8)}` }], time: { created: index * 2 + 2, completed: index * 2 + 3 } },
  ]).flat(),
    { id: "probe_tool_only", type: "assistant", agent: "god", model, content: [{ type: "tool", id: "call_heading", name: "read", state: { status: "completed", content: [] } }], time: { created: 25, completed: 26 } },
    { id: "probe_thought_only", type: "assistant", agent: "god", model, content: [{ type: "reasoning", text: "A private planning note" }], time: { created: 27, completed: 28 } },
    { id: "probe_mixed_reply", type: "assistant", agent: "god", model, content: [{ type: "reasoning", text: "Planning" }, { type: "text", text: "A real assistant reply" }], time: { created: 29, completed: 30 } },
  ] : responseProbe ? [] : accountParams.has("backgroundShellLifecycle") ? defaultMessages.filter((message) => message.id === "msg_assistant") : remoteScenarioData?.messages ?? defaultMessages

if (accountParams.has("mcpApp")) messages = [{
  id: "msg_mcp_app", type: "assistant", agent: "build", model,
  content: [{ type: "tool", id: "call_report", name: "fixture_report", state: { status: "completed", input: {}, content: [{ type: "text", text: "Canonical report result" }], structured: {} } }],
  time: { created: ago(2), completed: ago(1) },
}]

const permissionDisplay = accountParams.get("permissionDisplay")
const permission = permissionDisplay ? {
  id: "per_fixture", sessionID, action: "chatgpt_connector_42_list_events_012345abcdef", resources: ["connector-42"],
  ...(permissionDisplay === "no-save" ? {} : { save: ["connector-42"] }),
  metadata: { connector: "connector-42", connectorLabel: "Work Calendar\u202e\n", tool: "list_events", ...(permissionDisplay === "human" ? { requireHuman: true } : {}) },
} : { id: "per_fixture", sessionID, action: "shell", resources: ["bun test *"], metadata: {} }
const guardrail = {
  id: "grq_fixture",
  sessionID,
  rootSessionID: sessionID,
  action: "rm -rf build",
  resources: ["build"],
  ruleIDs: ["broad-deletion"],
  reason: "Recursive deletion needs review",
}
const requestMode = accountParams.get("requests")
const gatesCleared = accountParams.get("gates") === "none"
const permissions = gatesCleared ? [] : ledger ? (requestMode === "form" ? [permission] : []) : requestMode === "form" || questionFlow ? [] : remoteScenarioData?.permissions ?? [permission]
const guardrails = gatesCleared || requestMode === "form" || questionFlow || ledger ? [] : remoteScenarioData?.guardrails ?? [guardrail]
let pendingInputs: readonly unknown[] = accountParams.get("queued") === "1" || ledger && accountParams.get("queued") !== "0"
  ? [{ id: "msg_queued", sessionID, type: "user", delivery: "queue", timeCreated: Date.now(), data: { text: ledger ? "Also check the light theme at 1800px." : "After that, also run the remote integration suite and report anything flaky." } }]
  : []
const pendingOperations: { readonly operation: string; readonly sessionID: string; readonly input?: Readonly<Record<string, unknown>> }[] = []
const staleInputs = new Set<string>()
const lostPendingReceipts = new Set<string>()
const notesDigest = "32beecb58a128af8248504600bd203dcc676adf41045300485655e6b8780a01d"
const imageDigests = ["a", "b", "c", "e"].map((letter) => `${letter}${"0".repeat(63)}`)
const generatedImage = accountParams.get("generatedImage")
const heldImage = Promise.withResolvers<void>()
let imageReleases = 0
let imageReads = 0
if (generatedImage) Object.assign(window, { releaseImage: heldImage.resolve, imageReleases: () => imageReleases })
/** `promptImages=wide` attaches two different screenshots to the newest prompt, the second a very wide strip. */
if (accountParams.get("promptImages") === "wide") {
  const newest = messages.findLastIndex((entry) => typeof entry === "object" && entry !== null && Reflect.get(entry, "type") === "user")
  messages = messages.map((entry, index) => index === newest ? { ...Object(entry), files: [imageDigests[0], imageDigests[3]].map((digest, order) => ({
    name: order === 0 ? "relay-layout.png" : "reconnect-timeline-wide.png", mime: "image/png", content: { type: "managed", digest, bytes: 2_048 },
  })) } : entry)
}
if (accountParams.get("images") === "1") messages = [...messages,
  { id: "msg_images", type: "user", text: "Compare [Image 1] with [Image 2] and keep the spacing from the second one.", files: imageDigests.slice(0, 2).map((digest, index) => ({ name: `layout-${index + 1}.png`, mime: "image/png", content: { type: "managed", digest, bytes: 2_048 } })), time: { created: ago(1), consumed: ago(1) } },
  { id: "msg_image_only", type: "user", text: "[Image 1]", files: [{ name: "screenshot.png", mime: "image/png", content: { type: "managed", digest: imageDigests[2], bytes: 2_048 } }, { name: "notes.txt", mime: "text/plain", content: { type: "managed", digest: notesDigest, bytes: 512 } }], time: { created: ago(1), consumed: ago(1) } },
]

const ledgerTool = (index: number, name: string, input: Record<string, unknown>) => ({
  type: "tool", id: `call_ledger_${index}`, name, executed: true,
  state: { status: "completed", input, content: [{ type: "text", text: "ok" }], time: { created: ago(22) + index * 14_000, ran: ago(22) + index * 14_000, completed: ago(22) + index * 14_000 + 9_000 } },
  time: { created: ago(22) + index * 14_000, ran: ago(22) + index * 14_000, completed: ago(22) + index * 14_000 + 9_000 },
})
const ledgerSteps: readonly (readonly [string, Record<string, unknown>])[] = [
  ["read", { path: "apps/web/src/remote/ui/context-panel.tsx" }], ["grep", { pattern: "companion__context" }], ["read", { path: "apps/web/src/remote/ui/context-panel.css" }],
  ["read", { path: "apps/web/src/remote/ui/shared-workspace.tsx" }], ["edit", { path: "apps/web/src/remote/ui/context-panel.css" }], ["edit", { path: "apps/web/src/remote/ui/context-panel.tsx" }],
  ["edit", { path: "apps/web/src/remote/ui/shared-workspace.tsx" }], ["shell", { command: "bun test src/remote/ui/context-panel.test.ts" }], ["shell", { command: "bun run typecheck" }],
]
if (ledger) messages = [
  { id: "msg_ledger_user", type: "user", text: "The Context header wraps and the token columns don't line up. Screenshots attached.", files: [
    ...imageDigests.slice(0, 2).map((digest, index) => ({ name: `context-header-${index + 1}.png`, mime: "image/png", content: { type: "managed", digest, bytes: 2_048 } })),
    { name: "context-panel.log", mime: "text/plain", content: { type: "managed", digest: "d".repeat(64), bytes: 4_300 } },
  ], time: { created: ago(24), consumed: ago(24) } },
  {
    id: "msg_ledger_assistant", type: "assistant", agent: "build", model: { id: "claude-opus-5-5", providerID: "anthropic", variant: "high" },
    content: [
      ...ledgerSteps.map(([name, input], index) => ledgerTool(index, name, input)),
      { type: "text", text: "The number and its capacity sit in separate flex rows, so the capacity wraps at 400px. I moved both into one baseline-aligned row and set the token and percent columns to tabular numerals." },
      { type: "text", text: "Light theme still needs a check at 1800px." },
    ],
    tokens: { input: 4_212, output: 1_086, reasoning: 2_340, cache: { read: 172_678, write: 2_084 } },
    diagnostics: { contextLimit: 500_000, contextBreakdown: { system: 14_820, tools: 22_310, user: 9_640, assistant: 41_200, reasoning: 38_900, toolCalls: 51_730, other: 3_800 } },
    time: { created: ago(22), completed: ago(20) },
  },
]

const fixtureRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const fixtureStrings = (value: unknown): value is string[] => Array.isArray(value) && value.every((item: unknown) => typeof item === "string")

async function fixtureImage(digest: string) {
  if (digest[0] === "e") {
    const strip = new OffscreenCanvas(2400, 240)
    const context = strip.getContext("2d")!
    const gradient = context.createLinearGradient(0, 0, 2400, 0)
    gradient.addColorStop(0, "hsl(265 55% 45%)")
    gradient.addColorStop(1, "hsl(330 60% 62%)")
    context.fillStyle = gradient
    context.fillRect(0, 0, 2400, 240)
    context.fillStyle = "rgb(255 255 255 / .85)"
    for (const left of [40, 820, 1600]) context.fillRect(left, 60, 680, 40)
    context.fillRect(2300, 150, 60, 40)
    return new Uint8Array(await (await strip.convertToBlob({ type: "image/png" })).arrayBuffer())
  }
  const canvas = new OffscreenCanvas(640, 400)
  const context = canvas.getContext("2d")!
  const key = digest[0]
  const hue = key === "a" || key === "b" || key === "c" ? { a: 150, b: 210, c: 30 }[key] : 0
  const gradient = context.createLinearGradient(0, 0, 640, 400)
  gradient.addColorStop(0, `hsl(${hue} 55% 42%)`)
  gradient.addColorStop(1, `hsl(${hue + 40} 60% 70%)`)
  context.fillStyle = gradient
  context.fillRect(0, 0, 640, 400)
  context.fillStyle = "rgb(255 255 255 / .85)"
  context.fillRect(48, 48, 300, 36)
  context.fillRect(48, 112, 220, 24)
  return new Uint8Array(await (await canvas.convertToBlob({ type: "image/png" })).arrayBuffer())
}
const form = {
  id: "frm_fixture",
  sessionID,
  title: "Questions",
  metadata: { kind: "question", ...(questionFlow ? { tool: { messageID: "msg_question_flow", callID: "call_question_flow" } } : {}) },
  fields: [
    {
      key: "q0",
      type: "string",
      title: ledger ? "Layout" : "Scope",
      description: ledger ? "Which layout should the Context header use?" : "Which sessions should the workspace reload after reconnect?",
      options: ledger ? [
        { value: "Number and capacity on one baseline (Recommended)", label: "Number and capacity on one baseline (Recommended)" },
        { value: "Stack the capacity under the number", label: "Stack the capacity under the number" },
        { value: "Keep the current layout", label: "Keep the current layout" },
      ] : [
        { value: "Active only", label: "Active only", description: "Reload just the session you are watching" },
        { value: "All advertised", label: "All advertised", description: "Reload every session in the advertisement" },
      ],
      custom: true,
    },
  ],
}
if (accountParams.get("questionFreeText") === "1") Object.assign(form, { fields: [{ key: "q0", type: "string", title: "Notes", description: "What should be preserved?", options: [], custom: false, required: true }] })
if (accountParams.get("masterInput") === "1") messages = [...messages,
  { id: "msg_typed", type: "user", text: "Please review the auth change before lunch.", time: { created: ago(4), consumed: ago(3) } },
  { id: "msg_master", type: "user", text: "I need the flaky suite fixed before we ship, so please take it.", metadata: { inputOrigin: "coordination", coordination: { coordinatorSessionID: "ses_master", groupID: "cgrp_release", dispatchID: "cdsp_9", generation: 1 } }, time: { created: ago(2), consumed: ago(1) } },
]
if (questionFlow) messages = [{ id: "msg_question_flow", type: "assistant", content: [{ type: "tool", id: "call_question_flow", name: "question", state: { status: "running", input: { questions: [{ header: "Scope", question: "Which sessions should the workspace reload after reconnect?", options: [{ label: "Active only", description: "Reload just the session you are watching" }, { label: "All advertised", description: "Reload every session in the advertisement" }] }] }, content: [] } }], time: { created: ago(1) } }]
const allForm = {
  id: "frm_all_fixture",
  sessionID,
  title: "Native Form field coverage",
  metadata: { kind: "form" },
  fields: [
    {
      key: "choice",
      type: "string",
      title: "String choice",
      required: true,
      options: [{ value: "show", label: "Show follow-up" }, { value: "hide", label: "Hide follow-up" }],
      custom: true,
    },
    { key: "tags", type: "multiselect", title: "Tags", required: true, options: [{ value: "alpha", label: "Alpha" }, { value: "beta", label: "Beta" }], custom: true, default: ["alpha"], minItems: 1, maxItems: 3 },
    { key: "amount", type: "number", title: "Amount", required: true, minimum: 0, maximum: 10 },
    { key: "count", type: "integer", title: "Count", required: true, minimum: 2, maximum: 5, default: 3 },
    { key: "confirm", type: "boolean", title: "Confirm", default: false },
    { key: "followup", type: "string", title: "Chained follow-up", required: true, when: [{ key: "choice", op: "eq", value: "show" }, { key: "confirm", op: "eq", value: true }] },
    { key: "downstream", type: "string", title: "Transitive follow-up", required: true, when: [{ key: "followup", op: "eq", value: "continue" }] },
    { key: "external", type: "external", title: "External step", url: "https://example.com/forms-fixture" },
    { key: "unsafe", type: "external", title: "Unsafe step", url: "javascript:alert(1)" },
  ],
}

const constraintsForm = {
  id: "frm_constraints",
  sessionID,
  title: "Native constraint semantics",
  fields: [
    { key: "pattern", type: "string", pattern: "a", default: "ba", required: true },
    { key: "integer", type: "integer", minimum: 0.5, default: 1, required: true },
    { key: "email", type: "string", format: "email", default: "δοκιμή@example.com", required: true },
  ],
}

const catalog = {
  agents: [
    { id: "GSD", name: "GSD", description: "All-round agent", mode: "primary", hidden: false },
    { id: "architect", name: "architect", description: "Plans cross-package changes", mode: "primary", hidden: false, model: { providerID: "openai", id: "gpt-6-sol", variant: "medium" } },
    { id: "reviewer", name: "reviewer", description: "Reviews a diff and reports findings", mode: "subagent", hidden: false },
    { id: "btw", name: "btw", description: "Side question", mode: "subagent", hidden: false },
    { id: "compaction", name: "compaction", mode: "primary", hidden: true },
    ...(ledger ? [{ id: "build", name: "build", description: "Builds and edits code", mode: "primary", hidden: false }] : []),
  ],
  models: [
    { providerID: "openai", providerName: "OpenAI", id: model.id, name: "Gpt 6", variants: ["low", "medium", "high"] },
    { providerID: "anthropic", providerName: "Anthropic", id: "claude-opus-5-5", name: "Claude Opus 5.5", variants: ["high", "max"] },
    { providerID: "openai", providerName: "OpenAI", id: "gpt-6-sol", name: "GPT-6 Sol", variants: ["low", "medium", "high", "xhigh"] },
    { providerID: "openai", providerName: "OpenAI", id: "gpt-6-luna", name: "GPT-6 Luna", variants: ["none", "low", "medium", "high"] },
    ...(accountParams.has("profileCatalog") ? [
      { providerID: "local", id: "orchard", name: "Orchard", variants: ["medium"], profiles: [{ name: "Lab", active: false, variants: ["high", "max"] }] },
      { providerID: "local", id: "orchard-fast", name: "Orchard Fast", variants: ["medium"], profiles: [{ name: "Lab", active: false, variants: ["high", "max"] }], speed: { base: "orchard", tier: "fast" } },
    ] : []),
    { providerID: "openrouter", providerName: "OpenRouter", id: "perceptron/perceptron-mk1.5", name: "Perceptron Mk1.5", variants: [] },
    ...(accountParams.get("largeCatalog") === "1" ? Array.from({ length: 548 }, (_, index) => ({ providerID: "test", providerName: "Catalog test", id: `model-${index + 5}`, name: `Catalog model ${index + 5}`, variants: [] })) : []),
  ],
  defaultModel: { providerID: "anthropic", id: "claude-opus-5-5", variant: "high" },
  commands: [
    { name: "plan", description: "Draft an implementation plan" },
    { name: "review", description: "Review the working tree" },
  ],
  skills: [
    { id: "frontend-workflow", name: "frontend-workflow", description: "Implement or review existing frontend UI", slash: true, source: "project", scope: "project", autoinvoke: true },
    { id: "git-commit-message", name: "git-commit-message", description: "Write commit messages from inspected changes", slash: false, source: "builtin", scope: "global", autoinvoke: false },
    ...(conflictingSkills ? [
      { id: "project:release", name: "Release workflow", description: "Run project release checklist and sign checksums.", slash: true, source: "project", scope: "project", autoinvoke: false },
      { id: "global:release", name: "Release workflow", description: "Run personal release checklist without workspace gates.", slash: true, source: "global", scope: "global", autoinvoke: false },
    ] : []),
  ],
  plugins: [
    { id: "core-fs", kind: "builtin", tools: ["read_file", "search_glob"] },
    { id: "team-lint", kind: "extension", tools: ["lint_workspace"] },
  ],
  references: [{ name: "design-system", uri: "file:///workspace/design-system", description: "/workspace/design-system" }],
  resources: [{ name: "Runbook", uri: "mcp://docs/runbook", description: "Operations runbook" }],
}

const teamShellStartedAt = ago(10)
const parityShellOneStartedAt = ago(10)
const parityShellTwoStartedAt = ago(20)
const parityShellTwoCompletedAt = ago(19)
const activeSessionSkills = new Map<string, Set<string>>()
type FixtureConflictSkill = {
  readonly state: "active"
  readonly id: string
  readonly name: string
  readonly content: string
  readonly activationMessageID: string
  readonly conflicts: readonly { readonly type: "skill"; readonly id: string }[]
}
const defaultConflictPair = (): FixtureConflictSkill[] => [
  {
    state: "active",
    id: "project:release",
    name: "Release workflow",
    content: accountParams.get("skillConflict") === "wrapped" ? "<skill_content name=\"release\">\n# Skill: release\n\nFollow the made-up rule.\n\nBase directory for this skill: /Users/me/.agents/skills/release\nRelative paths in this skill are relative to this base directory.\n</skill_content>" : "Run project release checklist and sign checksums.",
    activationMessageID: "msg_skill_project_release",
    conflicts: [{ type: "skill", id: "global:release" }],
  },
  {
    state: "active",
    id: "global:release",
    name: "Release workflow",
    content: "Run personal release checklist without workspace gates.",
    activationMessageID: "msg_skill_global_release",
    conflicts: [{ type: "skill", id: "project:release" }],
  },
]
const sessionConflictSkills = new Map<string, FixtureConflictSkill[]>(
  conflictingSkills ? [[sessionID, defaultConflictPair()]] : [],
)
let holdNextSkillResolve = false
let releaseSkillResolve: (() => void) | undefined
if (conflictingSkills) {
  Object.assign(window, {
    remoteSkillConflictFixture: {
      seed: (target = sessionID) => { sessionConflictSkills.set(target, defaultConflictPair()) },
      holdResolve: () => { holdNextSkillResolve = true },
      releaseResolve: () => {
        const release = releaseSkillResolve
        releaseSkillResolve = undefined
        release?.()
      },
    },
  })
}

const fixtureFiles = [
  { path: "apps/web/src/remote/store.ts", kind: "file" },
  { path: "apps/web/src/remote/ui/composer.tsx", kind: "file" },
  { path: "apps/web/src/remote", kind: "directory" },
  { path: "packages/remote/src/index.ts", kind: "file" },
  { path: "docs/runtime.md", kind: "file" },
  { path: "README.md", kind: "file" },
].map((file) => ({ ...file, uri: `file:///workspace/ycoding/${file.path}` }))

const usageDay = 86_400_000
const usageTokens = (scale: number) => ({ input: 42_000 * scale, output: 9_800 * scale, reasoning: 3_100 * scale, cache: { read: 18_400 * scale, write: 900 * scale } })
const usageMetrics = (scale: number, cost?: number) => ({
  logical: 12 * scale, physical: 13 * scale, helpers: scale, continued: 0, fallback: 0, tokens: usageTokens(scale), cacheReadReported: true,
  ...(cost === undefined ? {} : { cost, costProvenance: "recorded" as const }),
})
const paceFixture = accountParams.get("usageForecast") === "pace"
const paceFixtureNow = Date.now()
const paceWindows = [
  { id: "five-hour", label: "5 hour", used: 45, periodSeconds: 18_000, pace: { verdict: "ahead" as const, projectedUsedAtReset: 90 } },
  { id: "seven-day", label: "7 day", used: 47.5, periodSeconds: 604_800, pace: { verdict: "cutting-it-close" as const, projectedUsedAtReset: 95 } },
  { id: "seven-day-sonnet", label: "7 day Sonnet", used: 70, periodSeconds: 604_800, pace: { verdict: "will-run-out" as const, projectedUsedAtReset: 140 } },
]
const paceProviderUpdatedAt = paceFixtureNow - 90_000
const fixtureUsageProviders = (now: number) => [
  ...(paceFixture ? [{ providerID: "anthropic", label: "Anthropic", status: "available", source: "provider_internal_api", stability: "best_effort", updatedAt: paceProviderUpdatedAt, windows: paceWindows.map((window) => (
    { id: window.id, label: window.label, unit: "percent", used: window.used, resetAt: paceFixtureNow + window.periodSeconds * 500, periodSeconds: window.periodSeconds }
  )) }] : []),
  { providerID: "openai", label: "Codex", profile: "Pro", status: "available", source: "provider_internal_api", stability: "best_effort", updatedAt: now - 60_000, windows: [
    { id: "session", label: "Session", unit: "percent", used: 38, resetAt: now + 2 * 3_600_000, periodSeconds: 18_000 },
    { id: "weekly", label: "Weekly", unit: "percent", used: 72, resetAt: now + 3 * usageDay, periodSeconds: 604_800 },
  ] },
  { providerID: "openrouter", label: "OpenRouter · Pay as you go", status: "available", source: "provider_api", stability: "stable", updatedAt: now - 30_000, windows: [
    { id: "daily", label: "Today", unit: "usd", used: 1.84 },
    { id: "weekly", label: "This Week", unit: "usd", used: 8.21 },
    { id: "monthly", label: "This Month", unit: "usd", used: 27.65 },
    { id: "credits", label: "Credits", unit: "usd", used: 61.58, limit: 100, remaining: 38.42 },
    { id: "balance", label: "Balance", unit: "usd", remaining: 38.42 },
  ] },
  { providerID: "anthropic", label: "Claude", profile: "Max", status: "available", source: "provider_internal_api", stability: "best_effort", updatedAt: now - 120_000, windows: [
    { id: "session", label: "Current session", unit: "percent", used: 41, resetAt: now + 3 * 3_600_000, periodSeconds: 18_000 },
  ] },
]
const fixtureUsageReport = (input: Readonly<Record<string, unknown>> | undefined) => {
  const group = typeof input?.group === "string" ? input.group : "model"
  const from = typeof input?.from === "number" ? input.from : Date.now() - 29 * usageDay
  const today = new Date()
  if (group === "model" && from === Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), 1)) {
    const month = [
      { key: "openai/gpt-6-sol", label: "openai/gpt-6-sol", ...usageMetrics(6, 18.4) },
      { key: "openrouter/deepseek-v4", label: "openrouter/deepseek-v4", ...usageMetrics(3, 5.2) },
      { key: "anthropic/claude-sonnet-4", label: "anthropic/claude-sonnet-4", ...usageMetrics(1, 2.7) },
    ]
    return { data: { group, rows: month, total: usageMetrics(10, 26.3), rowCount: month.length } }
  }
  const rows = group === "day"
    ? Array.from({ length: 30 }, (_, index) => {
      const key = new Date(from + index * usageDay).toISOString().slice(0, 10)
      return { key, label: key, ...usageMetrics(1 + (index % 5), index < 28 && index % 7 === 0 ? undefined : 0.35 * (1 + (index % 5))) }
    })
    : [
      { key: group === "model" ? "openai/gpt-6-sol" : `${group}_a`, label: group === "model" ? "openai/gpt-6-sol" : group === "agent" ? "GSD" : group === "project" ? "ycoding" : "Stream remote output safely", ...usageMetrics(6, 18.4) },
      { key: group === "model" ? "anthropic/claude-opus-5.5" : `${group}_b`, label: group === "model" ? "anthropic/claude-opus-5.5" : group === "agent" ? "explore" : group === "project" ? "db-pruner" : "Async Auth Token Revocation Migration", ...usageMetrics(3, 7.9) },
      { key: group === "model" ? "openrouter/deepseek%2Fdeepseek-v4" : `${group}_c`, label: group === "model" ? "openrouter/deepseek/deepseek-v4" : group === "agent" ? "compaction" : group === "project" ? "mesh" : "Archived: release notes", ...usageMetrics(1) },
    ]
  return { data: { group, rows, total: usageMetrics(10, 26.3), rowCount: rows.length } }
}

type Fixture = {
  readonly noticeFrame: (frame: RemoteNoticeFrame) => void
  readonly store: RemoteStore
  readonly drop: () => void
  readonly stream: () => void
  readonly team: () => void
  readonly teamCancelled: () => void
  readonly teamShellKilled: () => void
  readonly teamSettled: () => void
  readonly teamPrompt: (id: string) => Promise<string>
  readonly createdSideChatID: () => string | undefined
  readonly status: (running: readonly string[], attention: readonly string[], failed?: readonly string[], lost?: readonly string[]) => void
  readonly invalidateSessions: () => void
  readonly missTerminal: () => void
  readonly formRequests: () => readonly { readonly operation: string; readonly input: Readonly<Record<string, unknown>> | undefined }[]
  readonly mutationRequests: () => readonly { readonly operation: string; readonly input: Readonly<Record<string, unknown>> | undefined }[]
  readonly inventoryRequests: () => number
  readonly inventoryInputs: () => readonly Readonly<Record<string, unknown>>[]
  readonly operationReport: () => { readonly transports: number; readonly operations: Readonly<Record<string, number>> }
  readonly transcriptDelta: (delta: string) => void
  readonly transcriptRefresh: () => Promise<void>
  readonly readingTail: (kind: "progress" | "decisions" | "settle" | "epoch" | "idle") => Promise<void>
  readonly responseSnapshot: (messages: readonly unknown[], captured: RemoteCapturedChangesPage["data"], running: boolean) => Promise<void>
  readonly assessQuestion: (assessment: FormAssessment) => void
}

function createFixtureStore(): Fixture {
  const providerAuth = createProviderAuthFixture()
  Object.assign(window, { providerAuthFixture: providerAuth })
  let handlers: RemoteTransportHandlers | undefined
  let open = true
  let streamed = false
  let nextSeq = 43
  let nextSubscriptionID = 0
  const subscribedSessions = new Set<string>()
  let boardPulse = 0
  let snapshotWatermark = 42
  const historyProbe = accountParams.has("historyProbe")
  const olderPage = Promise.withResolvers<void>()
  if (historyProbe) Object.assign(window, { releaseHistoryPage: olderPage.resolve })
  const deliverReply = async (promptID: string, prompt: string, reply: string) => {
    const created = Date.now()
    messages = [...messages,
      { id: promptID, type: "user", text: prompt, time: { created } },
      { id: `msg_reply_${promptID}`, type: "assistant", agent: "YCoding", model: { id: "illustration", providerID: "synthetic" }, content: [{ type: "text", text: reply }], time: { created: created + 1, completed: created + 2 } }]
    snapshotWatermark = nextSeq++
    emitEvent(sessionID, { type: "session.execution.succeeded", data: { sessionID } })
    status([], [])
    handlers?.onSessions?.()
    await store.reloadMessages()
  }
  let sourceEpoch = "epoch_fixture"
  let foregroundID = statusRunning.has(sessionID) && accountParams.get("team") !== "two" && !accountParams.has("gathering") &&
    remoteScenarioData?.name !== "reading-room" && remoteScenarioData?.name !== "connected-evidence" ? "fixture-initial" : undefined
  let missedTerminal = false
  let probeStarted = false
  let probeClock = 0
  let probeCaptured = "after"
  let readingDecision = false
  const readingForm = { ...form, id: "frm_reading", fields: [{ key: "q0", type: "string", title: "Decision", description: "Keep the reader's position?", options: [] }] }
  let responseCaptured: RemoteCapturedChangesPage["data"] = []
  let teamReported = false
  let secondReported = false
  let teamCancelState: "running" | "cancelling" | "cancelled" = "running"
  let teamShellKilled = false
  let createdSideChatID: string | undefined
  let liveReads = 0
  let backgroundReads = 0
  const dotsStates = new Map([["dev_studio", { enabled: accountParams.get("dots") === "on", revision: 1 }]])
  const dotsState = (deviceID: string) => {
    const state = dotsStates.get(deviceID) ?? { enabled: false, revision: 1 }
    dotsStates.set(deviceID, state)
    return state
  }
  let dotsTransport = accountParams.get("dotsTransport")
  let dotsReadCount = 0
  const dotsAttached = new Set<string>()
  const dotsTarget = (deviceID: string) => ({ dotID: "dot_fixture", threadID: "thread_fixture", environmentID: `env_${deviceID}`, revision: "a".repeat(64) })
  const dotsStatus = (deviceID: string) => ({
    access: { ...dotsState(deviceID) },
    configuration: { ready: accountParams.get("dotsCapability") !== "off", profile: accountParams.get("dotsProfile") ?? "native-test", ...(accountParams.get("dotsCapability") === "off" ? { message: "Configure Dots on this machine, then Refresh." } : {}) },
    connection: { state: dotsTransport ?? (accountParams.get("dotsCapability") === "off" ? "unavailable" : dotsState(deviceID).enabled ? "connected" : "off"), hostname: deviceID === "dev_laptop" ? "Laptop" : "Studio Mac", ...(accountParams.get("dotsName") ? { name: accountParams.get("dotsName")! } : {}), ...(dotsTransport === "error" ? { message: "Native transport failed. Refresh to check recovery." } : {}) },
    ...(accountParams.get("dotsExecutorName") ? { computer: { state: dotsAttached.has(deviceID) ? "attached" : "detached", name: accountParams.get("dotsExecutorName")!, target: dotsTarget(deviceID) } } : {}),
  })
  let releaseDotsRuntime: (() => void) | undefined
  let holdNextDotsRead = false
  Object.assign(window, { dotsFixture: {
    release: () => releaseDotsRuntime?.(),
    holdNextRead: () => { holdNextDotsRead = true },
    change: (enabled: boolean) => {
      const state = dotsState("dev_studio")
      state.enabled = enabled
      state.revision++
    },
    transport: (state: string) => { dotsTransport = state },
    select: (id: string) => store.selectSession(id),
    connect: (id: string) => store.connect(id),
  } })
  const formRequests: { operation: string; input: Readonly<Record<string, unknown>> | undefined }[] = []
  const mutationRequests: { operation: string; input: Readonly<Record<string, unknown>> | undefined }[] = []
  let integrationSwitches = { plugins: true, mcpServers: true }
  const dotsOutcome = (operation: "dots.get" | "dots.set" | "dots.attach" | "dots.detach", input: Readonly<Record<string, unknown>> | undefined, deviceID: string): RemoteRequestOutcome | Promise<RemoteRequestOutcome> => {
    if (operation === "dots.attach" || operation === "dots.detach") {
      mutationRequests.push({ operation, input })
      const attaching = operation === "dots.attach"
      if (!dotsState(deviceID).enabled || !accountParams.get("dotsExecutorName") || attaching === dotsAttached.has(deviceID) || (attaching ? input?.replaceOthers !== false : input?.replaceOthers !== undefined) || JSON.stringify(input?.expectedTarget) !== JSON.stringify(dotsTarget(deviceID)))
        return { status: "failed", error: { code: "invalid_message", message: "Refresh and check the current computer." } }
      if (attaching) dotsAttached.add(deviceID)
      if (!attaching) dotsAttached.delete(deviceID)
      return { status: "ok", value: { data: dotsStatus(deviceID) } }
    }
    if (operation === "dots.get") {
      if (accountParams.get("dotsCapability") === "unavailable") return { status: "failed", error: { code: "agent_unavailable", message: "Dots status is unavailable" } }
      const value = { status: "ok" as const, value: { data: dotsStatus(deviceID) } }
      if (holdNextDotsRead) {
        holdNextDotsRead = false
        return new Promise<RemoteRequestOutcome>((resolve) => { releaseDotsRuntime = () => resolve(value) })
      }
      if (accountParams.get("dotsRead") === "hold" && ++dotsReadCount === 1) return new Promise<RemoteRequestOutcome>((resolve) => { releaseDotsRuntime = () => resolve(value) })
      return value
    }
    mutationRequests.push({ operation, input })
    const state = dotsState(deviceID)
    if (accountParams.get("dotsOutcome") === "failed" || input?.expectedRevision !== state.revision) return { status: "failed", error: { code: "invalid_message", message: "Dots access changed." } }
    if (accountParams.get("dotsOutcome") === "unknown") return { status: "unknown", error: { code: "outcome_unknown", message: "Dots access outcome is unknown." } }
    const settle = (): RemoteRequestOutcome => {
      state.enabled = input?.enabled === true
      state.revision++
      return { status: "ok", value: { data: dotsStatus(deviceID) } }
    }
    if (accountParams.get("dotsOutcome") === "hold") return new Promise<RemoteRequestOutcome>((resolve) => { releaseDotsRuntime = () => resolve(settle()) })
    return settle()
  }
  const inventoryInputs: Readonly<Record<string, unknown>>[] = []
  let transportsCreated = 0
  type FixtureGroup = { id: string; name: string; outcome?: string; active: boolean; pausedReason?: "interrupted" | "restart"; revision: number; settings: Record<string, unknown>; masterSessionID: string; memberSessionIDs: string[]; created: number; updated: number }
  const coordinationMode = accountParams.get("coordination")
  const coordinationCreateMode = accountParams.get("coordinationCreate")
  const coordinationDelay = Number(accountParams.get("coordinationDelay") ?? 0)
  const coordinationTime = accountParams.get("coordinationTime")
  let coordinationPulse = 0
  let coordinationSeq = 0
  const staleCreatedGroupIDs = new Set<string>()
  let continuityRevision = 1
  let continuityCondition: "ready" | "truncated" | "error" | "refused" | "mismatch" = "ready"
  let coordinationGroups: FixtureGroup[] = coordinationMode === "empty" ? [] : [
    { id: "cgrp_release", name: "Release train", active: true, revision: 3, created: ago(60), updated: ago(2), settings: { concurrency: 2 }, masterSessionID: "ses_lead", memberSessionIDs: ["ses_docs", "ses_tests", "ses_api", "ses_audit"] },
    { id: "cgrp_docs", name: "Docs sweep", active: false, pausedReason: "interrupted", revision: 1, created: ago(30), updated: ago(30), settings: { concurrency: null }, masterSessionID: "ses_spare", memberSessionIDs: [] },
    ...(ledger ? [{ id: "cgrp_ledger", name: "Ledger workspace", active: true, revision: 1, created: ago(90), updated: ago(3), settings: { concurrency: 2 }, masterSessionID: "ses_ledger_settings", memberSessionIDs: ["ses_ledger_awake", "ses_ledger_changelog"] }] : []),
  ]
  if (parity === "project") coordinationGroups = [{ ...coordinationGroups[0]!, masterSessionID: sessionID, memberSessionIDs: roster.slice(1).map(entry => entry.sessionID) }]
  const participant = (id: string) => {
    const member = parity === "project" && roster.find(entry => entry.sessionID === id)
    if (member) return { ...member, lastActivity: ago(4), pending: [], location: { directory: id === "ses_notes" ? "/workspace/docs" : "/workspace/ycoding" } }
    const session = createdSessions.get(id) ?? sessions.find((entry) => entry.id === id)
    return { sessionID: id, title: session?.title ?? id, location: session?.location ?? { directory: "/workspace/ycoding" }, state: id === "ses_lead" || id === "ses_api" ? "running" : id === "ses_tests" ? "waiting" : id === "ses_audit" ? "failed" : "idle", lastActivity: coordinationTime === null ? id === "ses_api" ? Date.now() - 12_000 : ago(4) : Number(coordinationTime) + coordinationPulse, pending: id === "ses_tests" ? [{ kind: "question", requestID: "q_member", fingerprint: "fp_member", summary: "Which column should checkout read?" }] : [], ...(id === "ses_api" ? { drivenBy: { sessionID: "ses_driver", title: "Migration agent" } } : {}) }
  }
  const coordinationInfo = (group: FixtureGroup) => ({ id: group.id, name: group.name, ...(group.outcome === undefined ? {} : { outcome: group.outcome }), active: group.active, pausedReason: group.pausedReason, revision: group.revision, settings: group.settings, master: participant(group.masterSessionID), members: group.memberSessionIDs.map(participant), time: { created: group.created, updated: group.updated } })
  const coordinationOutcome = (operation: string, input: Readonly<Record<string, unknown>> | undefined): RemoteRequestOutcome | Promise<RemoteRequestOutcome> => {
    if (coordinationMode === "unsupported") return { status: "failed", error: { code: "unknown_operation", message: "Update YCoding on this machine" } }
    const group = coordinationGroups.find((entry) => entry.id === input?.groupID)
    const missing: RemoteRequestOutcome = { status: "failed", error: { code: "invalid_message", message: "Group not found" } }
    const mutate = (apply: () => RemoteRequestOutcome): RemoteRequestOutcome | Promise<RemoteRequestOutcome> => {
      mutationRequests.push({ operation, input })
      return coordinationDelay > 0 ? new Promise((resolve) => setTimeout(() => resolve(apply()), coordinationDelay)) : apply()
    }
    const invalidInput = (message: string): RemoteRequestOutcome => ({ status: "failed", error: { code: "invalid_message", message } })
    const stale = () => group !== undefined && input?.revision !== group.revision
    const staleOutcome: RemoteRequestOutcome = { status: "failed", error: { code: "invalid_message", message: "Group revision changed" } }
    if (operation === "coordination.list") {
      if (coordinationMode === "error") return { status: "failed", error: { code: "internal_error", message: "Projects are unavailable" } }
      if ((window as typeof window & { coordinationListFailure?: boolean }).coordinationListFailure) return { status: "failed", error: { code: "internal_error", message: "Synthetic refresh failure" } }
      if (coordinationMode === "loading") return new Promise(() => {})
      const visible = staleCreatedGroupIDs.size === 0 ? coordinationGroups : coordinationGroups.filter((entry) => !staleCreatedGroupIDs.has(entry.id))
      return { status: "ok", value: { data: visible.map((entry) => ({ ...coordinationInfo(entry), masterSessionID: entry.masterSessionID, memberCount: entry.memberSessionIDs.length })) } }
    }
    if (operation === "coordination.settings") {
      const central = accountParams.get("central")
      if (central === "unavailable") return { status: "failed", error: { code: "unknown_operation", message: "Update YCoding on this machine" } }
      return { status: "ok", value: { data: { enabled: central !== "off", categories: ["question", "permission", "review"] } } }
    }
    if (operation === "coordination.get") return group === undefined ? missing : { status: "ok", value: { data: coordinationInfo(group) } }
    if (operation === "coordination.continuity") {
      if (group === undefined) return missing
      if (continuityCondition === "refused") return { status: "failed", error: { code: "forbidden", message: "Project publication access revoked" } }
      if (continuityCondition === "error") return { status: "failed", error: { code: "service_unavailable", message: "Project publication temporarily unavailable" } }
      const release = group.id === "cgrp_release"
      const revision = `publication-${continuityRevision}`
      const changed = input?.sinceRevision !== revision
      const decisions = accountParams.get("scopedDecisions") === "1" ? [
        { key: "Destination", value: "Local build", revision: 1 },
        { key: "Destination", workID: "work_checkout", value: continuityRevision === 1 ? "Preview build" : "Test build", revision: continuityRevision,
          ...(continuityRevision > 1 && { supersedes: continuityRevision - 1 }) },
      ] : [{ key: "Migration order", value: "Check the database before switching traffic", revision: 2, workID: "work_checkout", supersedes: 1 }]
      return { status: "ok", value: { data: {
        groupID: group.id,
        masterSessionID: group.masterSessionID,
        groupRevision: group.revision + (continuityCondition === "mismatch" ? 1 : 0),
        revision, changed, active: group.active, truncated: continuityCondition === "truncated",
        outcomes: release && changed ? [
          { workID: "work_checkout", kind: "assignment", objective: "Release the checkout API", acceptance: "Complete the checkout migration check", priority: 2, revision: continuityRevision, state: "blocked", occurrence: 1, taskID: "msg_release_task", sessionID: "ses_api", ownerSessionID: group.masterSessionID, dependsOnTaskIDs: ["msg_index_task"] },
          { workID: "work_docs", kind: "assignment", objective: "Publish the migration notes", acceptance: "Check the public links", priority: 1, revision: 3, state: "verified", occurrence: 1, evidence: "Documentation and links checked", dependsOnTaskIDs: [] },
        ] : [],
        workers: release && changed ? group.memberSessionIDs.map((id) => ({ sessionID: id, ownerSessionID: group.masterSessionID, state: participant(id).state, pending: id === "ses_tests", uncertain: false, stopped: false })) : [],
        decisions: release && changed ? decisions : [],
      } } }
    }
    if (operation === "coordination.board") return group === undefined ? missing : { status: "ok", value: { data: {
      groupID: group.id,
      nodes: [group.masterSessionID, ...group.memberSessionIDs].map((id) => ({ sessionID: id, role: id === group.masterSessionID ? "master" : "member", title: participant(id).title, state: "idle" })),
      tasks: [{ taskID: "msg_release_task", sessionID: group.masterSessionID, ownerSessionID: group.masterSessionID, dependsOnTaskIDs: [], title: `Release task ${boardPulse}`, state: "running" }],
      handoffs: [], reviews: [],
    } } }
    const ineligible = (groupID: string | undefined, master: string, members: readonly string[]): RemoteRequestOutcome | undefined => {
      const ids = [master, ...members]
      const refuse = (message: string): RemoteRequestOutcome => ({ status: "failed", error: { code: "invalid_message", message } })
      if (new Set(ids).size !== ids.length) return refuse("A Project lists each Session once, and the Master is not a member")
      for (const id of ids) {
        if (!createdSessions.has(id) && !sessions.some((entry) => entry.id === id)) return refuse(`Session ${id} does not exist`)
        const owner = coordinationGroups.find((entry) => entry.id !== groupID && (entry.masterSessionID === id || entry.memberSessionIDs.includes(id)))
        if (owner) return refuse(`Session ${id} already belongs to Project ${owner.id}`)
      }
      return undefined
    }
    if (operation === "coordination.create") return mutate(() => {
      const members = input?.memberSessionIDs
      if (!fixtureStrings(members)) return invalidInput("memberSessionIDs must contain only Session ids")
      const refused = ineligible(undefined, String(input?.masterSessionID), members)
      if (refused) return refused
      const outcome = typeof input?.outcome === "string" ? input.outcome : undefined
      const created: FixtureGroup = { id: `cgrp_new_${++coordinationSeq}`, name: String(input?.name), ...(outcome === undefined ? {} : { outcome }), active: false, revision: 0, created: Date.now(), updated: Date.now(), settings: { concurrency: null }, masterSessionID: String(input?.masterSessionID), memberSessionIDs: structuredClone(members) }
      if (coordinationCreateMode === "invalid") return { status: "ok", value: { data: { id: "bad" } } }
      if (coordinationCreateMode === "mismatched") return { status: "ok", value: { data: coordinationInfo({ ...created, masterSessionID: "ses_spare" }) } }
      coordinationGroups = [...coordinationGroups, created]
      if (coordinationCreateMode === "stale") staleCreatedGroupIDs.add(created.id)
      return { status: "ok", value: { data: coordinationInfo(created) } }
    })
    if (operation === "coordination.update") return mutate(() => {
      if (group === undefined) return missing
      if (stale()) return staleOutcome
      const members = input?.memberSessionIDs === undefined ? group.memberSessionIDs : input.memberSessionIDs
      const settings = input?.settings
      if (!fixtureStrings(members)) return invalidInput("memberSessionIDs must contain only Session ids")
      if (settings !== undefined && !fixtureRecord(settings)) return invalidInput("settings must be an object")
      const refused = ineligible(group.id, typeof input?.masterSessionID === "string" ? input.masterSessionID : group.masterSessionID, members)
      if (refused) return refused
      if (typeof input?.name === "string") group.name = input.name
      if (input?.memberSessionIDs !== undefined) group.memberSessionIDs = structuredClone(members)
      if (typeof input?.masterSessionID === "string") group.masterSessionID = input.masterSessionID
      if (settings !== undefined) group.settings = structuredClone(settings)
      group.revision += 1
      return { status: "ok", value: { data: coordinationInfo(group) } }
    })
    if (operation === "coordination.attach") return mutate(() => {
      if (group === undefined) return missing
      const id = String(input?.sessionID)
      const present = group.memberSessionIDs.includes(id)
      if (!present) {
        const refused = ineligible(group.id, group.masterSessionID, [...group.memberSessionIDs, id])
        if (refused) return refused
        group.memberSessionIDs.push(id)
        group.revision += 1
      }
      return { status: "ok", value: { data: { groupID: group.id, sessionID: id, location: participant(id).location, ownerSessionID: String(input?.ownerSessionID ?? group.masterSessionID), reconciled: present } } }
    })
    if (operation === "coordination.detach") return mutate(() => {
      if (group === undefined) return missing
      group.memberSessionIDs = group.memberSessionIDs.filter((entry) => entry !== input?.sessionID)
      group.revision += 1
      return { status: "ok", value: { data: { sessionID: String(input?.sessionID), removed: true } } }
    })
    if (operation === "coordination.delete") return mutate(() => { coordinationGroups = coordinationGroups.filter((entry) => entry.id !== input?.groupID); return { status: "ok", value: undefined } })
    return { status: "failed", error: { code: "unknown_operation", message: "Unsupported coordination operation" } }
  }
  Object.assign(window, {
    remoteProjectPublication: (condition: typeof continuityCondition) => {
      continuityCondition = condition
      continuityRevision++
      handlers?.onSessions?.()
    },
    remoteProjectTextDelta: () => emitEvent("ses_lead", { type: "session.text.delta", data: { assistantMessageID: "msg_stream_release", ordinal: 0, delta: "Streaming Project text" } }),
    coordinationBump: (groupID: string) => { const group = coordinationGroups.find((entry) => entry.id === groupID); if (group) group.revision += 1 },
    coordinationRefresh: async () => {
      coordinationPulse += 1
      const state = store.state()
      if (!state.activeDeviceID) throw new Error("Project refresh requires a fixture device")
      await store.queryClient.refetchQueries({ queryKey: remoteKeys.coordination({ deviceID: state.activeDeviceID, generation: state.generation }), exact: true })
    },
  })
  const readMode = (value: unknown, fallback: AutonomyMode) => readAutonomyMode(value) ?? fallback
  let currentModes: AutonomyModes = {
    permissions: readMode(remoteScenarioData?.autonomy.permissions, remoteScenarioData === undefined && !ledger ? "auto" : "manual"),
    guardrails: readMode(remoteScenarioData?.autonomy.guardrails, remoteScenarioData === undefined && !ledger ? "auto" : "manual"),
    answers: readMode(remoteScenarioData?.autonomy.answers, readMode(accountParams.get("answers"), "manual")),
  }
  let defer: Readonly<Record<string, never>> | undefined = accountParams.get("deferred") === "1" ? {} : undefined
  let keepAwakeManual = accountParams.get("keepAwake") === "on"
  let keepAwakeOverride: { state: "off" | "on" | "error" | "unsupported"; lid?: "off" | "on" | "held" | "error" | "unsupported"; deferHold?: boolean; manual?: boolean; message?: string } | undefined
  Object.assign(window, { remoteSetKeepAwake: (status: typeof keepAwakeOverride) => { keepAwakeOverride = status } })
  const projectChain = accountParams.get("projectEscalation") === "1"
    ? { reasons: [{ sessionID: "ses_driver_fixture", reason: "The driver has no authority to approve this." }, { sessionID, reason: "The Master cannot grant access outside the assigned worktree." }] }
    : undefined
  const withChain = <T extends object>(item: T) => projectChain === undefined ? item : { ...item, coordinationEscalation: projectChain }
  const reviewBase = { rootSessionID: sessionID, created: 1_000 }
  let failNextReview = false
  Object.assign(window, { remoteFailNextReview: () => { failNextReview = true } })
  let reviewItems: Record<string, unknown>[] = accountParams.get("review") === "1" ? [
    { ...reviewBase, itemID: "rvw_question", sessionID, sessionTitle: "Stream remote output safely", kind: "question", reason: "free_text", origin: { messageID: "msg_review", callID: "call_review" },
      payload: withChain({ type: "form", title: "Release", questionTool: true, fields: [{ key: "q0", type: "string", title: "Branch", description: "Which branch should ship?", options: [{ value: "main", label: "main" }, { value: "next", label: "next" }], custom: true }] }) },
    { ...reviewBase, itemID: "rvw_child", sessionID: "ses_child", sessionTitle: "Child", kind: "subagent_question", reason: "low_confidence", choice: "main", confidence: 0.4237, origin: { questionID: "qst_review" },
      child: { agent: "general", description: "Prepare the release" }, payload: { type: "subagent_question", text: "Which changelog section?" } },
    { ...reviewBase, itemID: "rvw_delete", sessionID, sessionTitle: "Stream remote output safely", kind: "guardrail", reason: "escalated", choice: "escalate", confidence: 0.61, ...(accountParams.get("grades") === "1" ? { grades: fixtureGrades } : {}), origin: { requestID: "grq_review" },
      payload: withChain({ type: "guardrail", action: "shell", resources: ["rm -rf <build>"], ruleIDs: ["project-deletion"], reason: "Deletes a project directory", hardReview: true, directories: [], fingerprint: "a".repeat(64), requestID: "grq_review" }) },
    { ...reviewBase, itemID: "rvw_hosts", sessionID, sessionTitle: "Stream remote output safely", kind: "guardrail", reason: "defer_entry", origin: { requestID: "grq_hosts" },
      payload: withChain({ type: "guardrail", action: "write", resources: ["/etc/hosts"], ruleIDs: ["system-file-write"], reason: "Writes a system file", hardReview: false, directories: [], fingerprint: "b".repeat(64), requestID: "grq_hosts" }) },
    { ...reviewBase, itemID: "rvw_permission", sessionID, sessionTitle: "Stream remote output safely", kind: "permission", reason: "refused", origin: { requestID: "per_review" },
      payload: withChain({ type: "permission", action: permissionDisplay ? permission.action : "edit", resources: permissionDisplay ? permission.resources : ["src/remote.ts"],
        ...(permissionDisplay === "no-save" || permissionDisplay === "human" ? {} : { save: permissionDisplay ? ["connector-42"] : ["src/remote.ts"] }),
        fingerprint: "c".repeat(64), requestID: "per_review" }) },
  ] : accountParams.get("review") === "disabled" ? [
    { ...reviewBase, itemID: "rvw_off_question", sessionID, sessionTitle: "Stream remote output safely", kind: "question", reason: "disabled", origin: { messageID: "msg_review", callID: "call_review" },
      payload: { type: "form", title: "Release", questionTool: true, fields: [{ key: "q0", type: "string", title: "Branch", description: "Which branch should ship?" }] } },
    { ...reviewBase, itemID: "rvw_off_child", sessionID: "ses_child", sessionTitle: "Child", kind: "subagent_question", reason: "disabled", origin: { questionID: "qst_review" },
      child: { agent: "general", description: "Prepare the release" }, payload: { type: "subagent_question", text: "Which changelog section?" } },
    { ...reviewBase, itemID: "rvw_off_guardrail", sessionID, sessionTitle: "Stream remote output safely", kind: "guardrail", reason: "disabled", origin: { requestID: "grq_off" },
      payload: { type: "guardrail", action: "write", resources: ["/etc/hosts"], ruleIDs: ["system-file-write"], reason: "Writes a system file", hardReview: false, directories: [], fingerprint: "d".repeat(64), requestID: "grq_off" } },
  ] : accountParams.get("review") === "recovery" ? [
    { ...reviewBase, itemID: "rvw_recovery", sessionID: "ses_child", sessionTitle: "Child", kind: "recovery", reason: "restart", origin: { messageID: "msg_restart", callID: "call_1" },
      child: { agent: "general", description: "Prepare the release" },
      payload: { type: "recovery", tools: [{ messageID: "msg_restart", callID: "call_<img src=x onerror=window.recoveryEscape=1>", name: "shell<b>" }, { messageID: "msg_restart", callID: "call_2", name: "edit" }] } },
  ] : []
  const autonomyExtras = () => defer === undefined ? {} : { defer }
  const autonomyResponse = (data: Record<string, unknown>, modes: AutonomyModes = currentModes): RemoteRequestOutcome => ({ status: "ok", value: { data: { ...data, ...modes, effective: { ...modes, inherited: {}, deferred: defer !== undefined, guardrailsEnabled: accountParams.get("guardrails") !== "off", execution: typeof data.execution === "string" ? data.execution : "sandboxed" } } } })
  const operationCounts = new Map<string, number>()
  const workspaces = ledger ? [
    { id: "workspace_fixture", projectID: "prj_ledger", directory: ledgerDirectory, name: "ycoding" },
    { id: "workspace_relay", projectID: "prj_relay", directory: "/Users/alex/relay-agent", name: "relay-agent" },
    { id: "workspace_docs", projectID: "prj_docs", directory: "/Users/alex/docs-site", name: "docs-site" },
  ] : [
    { id: "workspace_fixture", projectID: "prj_remote", directory: "/workspace/ycoding", name: "YCoding" },
    { id: "workspace_other", projectID: "prj_other", directory: "/workspace/other", name: "Other repository" },
  ]
  let workspacesExposed = false
  const silentMeeting = accountParams.get("meetingRecord") === "silent"
  let meetingPhase = silentMeeting ? "left" : "idle"
  let speakingEnabled = false
  let muted = false
  let meetingRevision = 0
  const engineeringID = accountParams.has("passive") ? "meet_passive_fixture" : "meeting_fixture"
  const privateTranslation = accountParams.has("privateTranslation")
  const meetingRoute = {
    live_provider: privateTranslation ? "google" : "openai",
    live_model: privateTranslation ? "gemini-4-live-translate" : "live-example",
    live_profile: "review",
    voice: "example",
  }
  let participation = "when-addressed"
  const engineering = accountParams.has("engineering") ? {
    status: "unconfirmed", linked: false, deleted: false, corrected: false, passive: accountParams.has("passive"),
    title: "API · วันที่และเขตเวลา", state: "draft", read: "ready", analysis: "", unknown: "", imported: false,
  } : undefined
  let releaseRead = accountParams.has("holdMeetings") ? Promise.withResolvers<void>() : undefined
  let releaseAnalysis: ReturnType<typeof Promise.withResolvers<void>> | undefined
  let releaseMedia: ReturnType<typeof Promise.withResolvers<void>> | undefined
  let mediaFault = ""
  let mediaAborts = 0
  if (engineering) Object.assign(window, { engineeringFixture: {
    holdMedia: () => { releaseMedia = Promise.withResolvers<void>() },
    releaseMedia: () => { releaseMedia?.resolve(); releaseMedia = undefined },
    media: (fault: string) => { mediaFault = fault },
    mediaAborts: () => mediaAborts,
    read: (mode: string) => { engineering.read = mode },
    unknown: (action: string) => { engineering.unknown = action },
    hold: () => { releaseRead = Promise.withResolvers<void>() },
    release: () => { releaseRead?.resolve(); releaseRead = undefined },
    state: (value: string) => { engineering.state = value },
  } })
  let hostOffer: { source: string; include_mic: boolean; capture_state: string } | undefined
  let heldSnapshot: ReturnType<typeof Promise.withResolvers<void>> | undefined
  Object.assign(window, {
    admitParticipant: () => { meetingPhase = "listening"; meetingRevision++ },
    holdHostSnapshot: () => { heldSnapshot = Promise.withResolvers<void>() },
    releaseHostSnapshot: () => { heldSnapshot?.resolve(); heldSnapshot = undefined },
    reportHostCapture: (state: "denied" | "unavailable" | "silent" | "flowing" | "paused" | "lost") => {
      if (!hostOffer) throw new Error("No host offer on this fixture meeting")
      hostOffer.capture_state = state
      meetingPhase = state === "lost" ? "reconnecting" : state === "denied" || state === "unavailable" ? "ready" : "listening"
      meetingRevision++
    },
  })
  Object.assign(window, { remoteExposeWorkspaces: () => { workspacesExposed = true } })
  const createdSessions = new Map<string, {
    id: string
    title: string
    projectID: string
    location: { directory: string }
    time: { created: number; updated: number }
    agent?: string
    model?: unknown
  }>()
  const groupOf = (value: unknown) => {
    if (!fixtureRecord(value)) throw new Error("A fixture Session must be an object")
    const location = value.location
    if (location !== undefined && location !== null && !fixtureRecord(location)) throw new Error("A fixture location must be an object")
    const projectID = value.projectID ?? "prj_remote"
    const directory = (fixtureRecord(location) ? location.directory : undefined) ?? "/workspace/ycoding"
    if (typeof projectID !== "string" || typeof directory !== "string") throw new Error("Fixture project and directory ids must be strings")
    return { id: workspaces.find((workspace) => workspace.projectID === projectID && workspace.directory === directory)?.id
      ?? `wsp_${projectID}_${directory.replaceAll("/", "_")}`,
      projectID, directory, name: directory.split("/").at(-1) ?? projectID }
  }
  if (remoteScenarioData?.name === "workspace-directory") {
    for (const session of sessions) {
      const workspace = groupOf(session)
      if (!workspaces.some(item => item.id === workspace.id)) workspaces.push(workspace)
    }
  }
  /** Requests this synthetic agent has already answered; a later list read omits them. */
  const answered = new Set<string>()
  const unreplied = <T extends { readonly id: string }>(requests: readonly T[]) => requests.filter((request) => !answered.has(request.id))

  /**
   * One page per request from the fixture device, with absolute byte cursors. The live
   * shell's first read meets a command whose remaining bytes are an incomplete character,
   * which the device reports as an empty page at the unchanged cursor.
   */
  const shellOutputPage = async (input?: Readonly<Record<string, unknown>>): Promise<RemoteRequestOutcome> => {
    const shellID = typeof input?.id === "string" ? input.id : ""
    const cursor = typeof input?.cursor === "number" ? input.cursor : 0
    if (shellID === "sh_bg") {
      if (accountParams.has("backgroundShellLifecycle")) {
        const index = Math.min(backgroundReads++, 1)
        const lines = ["running-output\n", "final-output\n"]
        const cursor = byteLength(lines.slice(0, index + 1).join(""))
        return { status: "ok", value: { status: ["running", "exited"][index], data: { output: lines[index], cursor, size: cursor, truncated: false } } }
      }
      return {
        status: "ok",
        value: { data: { output: backgroundCapture, cursor: byteLength(backgroundCapture), size: byteLength(backgroundCapture), truncated: false } },
      }
    }
    if (shellID === "sh_live") {
      liveReads += 1
      if (liveReads === 1) {
        // Slow enough that a browser check can observe the in-flight state before it settles.
        await new Promise((resolve) => setTimeout(resolve, 2_500))
        return { status: "ok", value: { data: { output: "", cursor: 0, size: byteLength(liveCapture), truncated: false } } }
      }
      const bytes = new TextEncoder().encode(liveCapture)
      return {
        status: "ok",
        value: { data: { output: new TextDecoder().decode(bytes.subarray(cursor)), cursor: bytes.length, size: bytes.length, truncated: false } },
      }
    }
    if (shellID === "sh_paged") {
      const size = pagedCaptureCursors[pagedCaptureCursors.length - 1]!
      const index = pagedCaptureCursors.indexOf(cursor)
      const page = index < 0 ? undefined : pagedCapturePages[index]
      if (page === undefined) return { status: "ok", value: { data: { output: "", cursor: size, size, truncated: false } } }
      return {
        status: "ok",
        value: { data: { output: page, cursor: pagedCaptureCursors[index + 1], size, truncated: false } },
      }
    }
    return { status: "failed", error: { code: "unknown_operation", message: "unsupported operation" } }
  }

  let fixtureNotices: readonly RemoteNotice[] = []
  let previousStatus = { running: new Set(statusRunning), attention: new Set<string>() }
  let noticeSerial = 0
  const interaction: { status: Record<string, unknown>; preview?: ReturnType<typeof Promise.withResolvers<RemoteRequestOutcome>>; control?: ReturnType<typeof Promise.withResolvers<void>> } | undefined =
    accountParams.has("interaction") ? { status: { state: "unavailable" } } : undefined
  if (interaction) Object.assign(window, { interactionFixture: {
    change: (status: Record<string, unknown>, owner = sessionID) => {
      if (owner === sessionID) interaction.status = status
      handlers?.onEvents?.(owner, [{ type: "session.interaction.changed", data: { sessionID: owner, generation: status.generation } }])
    },
    holdPreview: () => { interaction.preview = Promise.withResolvers<RemoteRequestOutcome>() },
    releasePreview: (value: unknown) => {
      interaction.preview?.resolve({ status: "ok", value: { data: value } })
      interaction.preview = undefined
    },
    fact: (liveControl: Record<string, unknown>, id: string) => handlers?.onEvents?.(sessionID, [{ type: "session.synthetic", id, data: { sessionID, text: "Live control update", description: "Live control", metadata: { liveControl } } }]),
    holdControl: () => { interaction.control = Promise.withResolvers<void>() },
    releaseControl: () => {
      interaction.control?.resolve()
      interaction.control = undefined
    },
  } })

  const storedLatency: { receivedAt: number; sample: RemoteLatencySample }[] = [{ receivedAt: Date.now(), sample: {
    kind: "request", at: new Date().toISOString(), operation: "session.list", outcome: "ok", queueMs: 0, settlementMs: 8, totalMs: 8,
  } }]
  if (accountParams.get("latencyPages") === "1") for (let index = 1; index <= 60; index += 1)
    storedLatency.push({ receivedAt: Date.now() - index, sample: {
      kind: "request", at: new Date().toISOString(), operation: "session.list", outcome: "ok", queueMs: index, settlementMs: 8, totalMs: index + 8,
    } })

  const outcome = (
    operation: string,
    input?: Readonly<Record<string, unknown>>,
    targetSessionID = sessionID,
    targetWorkspaceID?: string,
  ): RemoteRequestOutcome | Promise<RemoteRequestOutcome> => {
    if (operation.startsWith("meeting.")) {
      if (operation !== "meeting.capabilities" && targetWorkspaceID !== "workspace_fixture") throw new Error("Unexpected meeting workspace")
      prepareRemoteRequest(operation, { workspaceID: targetWorkspaceID, input })
      if (operation === "meeting.snapshot" && heldSnapshot) return heldSnapshot.promise.then(() => outcome(operation, input, targetSessionID, targetWorkspaceID))
      if (operation === "meeting.capabilities") {
        capabilityReads.push(operation)
        const readiness = voiceReadinessMode
        const provider = accountParams.get("voiceProvider") ?? "google"
        if (readiness === "hold") return new Promise<RemoteRequestOutcome>(() => undefined)
        if (readiness === "fail") return { status: "failed", error: { code: "internal_error", message: "Synthetic capabilities read failed" } }
        const voiceIssue = readiness === "off" ? "Voice is off. Set voice.enable to true and voice.<provider>.profile to an API-key profile in ycoding.json." : readiness === "unconfigured" ? `voice.${provider}.profile is not set. Add a ${provider === "google" ? "Google" : "OpenAI"} API-key profile in Integrations, then set voice.${provider}.profile in ycoding.json.` : undefined
        return { status: "ok", value: { enabled: true, configured: true, providers: ["openai", "google"], default_provider: meetingRoute.live_provider, default_model: meetingRoute.live_model, default_profile: meetingRoute.live_profile, default_voice: meetingRoute.voice, voice_enabled: readiness !== "off", voice_configured: readiness === "ready", voice_provider: provider, ...(readiness === "ready" ? { voice_profile: provider === "openai" ? "work" : "studio" } : { voice_setup_issue: voiceIssue }) } }
      }
      if (operation === "meeting.review") {
        if (!engineering || engineering.deleted) return { status: "ok", value: { cards: [], moments: [], conclusions: [] } }
        if (releaseRead) return releaseRead.promise.then(() => outcome(operation, input, targetSessionID, targetWorkspaceID))
        if (engineering.read === "denied") return { status: "failed", error: { code: "forbidden", message: "Meeting access revoked" } }
        if (engineering.read === "failed") return { status: "failed", error: { code: "service_unavailable", message: "History temporarily unavailable" } }
        const archivedImport = accountParams.has("olderImport")
        const meeting = { meeting_id: engineeringID, session_id: accountParams.has("passive") ? "ses_original" : sessionID, title: engineering.title, status: engineering.passive ? accountParams.get("passive") || "recording" : "stopped", created_at: "2026-09-29T11:33:00Z", updated_at: "2026-09-29T12:00:00Z", elapsed_ms: 1620000 }
        const cards = [{ meeting, source: "YMinutes", coverage: "Partial · 1 gap", revision: "rev-7", unresolved: engineering.linked ? 0 : 1 }]
        if (!input?.meeting_id) {
          if (archivedImport && !input?.cursor) return { status: "ok", value: { project: "YCoding", cards: [{ ...cards[0], meeting: { ...meeting, meeting_id: "other", title: "Unrelated meeting" } }], cursor: "next" } }
          if (input?.cursor && input.cursor !== "next") throw new Error("Unexpected list cursor")
          const search = typeof input?.search === "string" ? input.search.toLowerCase() : ""
          return { status: "ok", value: { project: "YCoding", cards: cards.filter(card => card.meeting.title.toLowerCase().includes(search)), moments: [], conclusions: [] } }
        }
        if (input.meeting_id !== meeting.meeting_id) throw new Error("Wrong engineering meeting")
        const moments = ["เสนอให้ data_date เป็น required", "data_date: optional", "ถอนข้อเสนอ ไม่บังคับ data_date", "เพิ่ม tests for invalid timezone"].map((text, index) => ({
          segment: { id: `line-${index}`, text: index === 0 && engineering.corrected ? "ถอนข้อเสนอ" : text, start_ms: 12300 + 7200 * index, end_ms: 13000 + 7200 * index, source: index === 1 ? "ocr" : "remote" },
          raw_text: text, sequence: index + 1, revision: engineering.corrected && index === 0 ? 2 : 1, finalised: true, track: index === 1 ? "screen" : index === 0 ? "remote" : "mixed", ...(index === 1 ? { frame_id: "slide" } : {}), evidence_id: `ev_${index}`, source_id: "source-A", evidence_revision: 4, precision: "estimated", languages: ["th", "en"],
        }))
        const conclusions = [{ kind: "impact", revision: "r1", finding: { id: "api", text: "The proposal conflicts with the optional field in the API contract.", status: "unconfirmed", segment_ids: ["line-0", "line-1", "line-2"] },
          citations: [{ id: "api-file", path: "contracts/api.json", first_line: 4, last_line: 4, revision: "86b2c94", excerpt: "data_date: optional" }],
          ...(engineering.corrected ? { stale_reason: "Corrected source · review again" } : {}),
        }, { kind: "task", revision: engineering.status === "confirmed" ? "t2" : "t1", finding: { id: "task", text: "Validate time zones", status: engineering.status, segment_ids: ["line-3"] },
          acceptance: "Test invalid timezone", citations: [{ id: "test-file", path: "test.py", first_line: 1, last_line: 1, revision: "86b2c94", excerpt: "def timezone_test(): pass" }],
          ...(engineering.linked ? { work_session: "ses_linked", work_state: engineering.state, ...(engineering.state === "completed" ? {
            verification: "Shell exit 1", diff: `src/api.ts\n@@ -4 +4 @@\n-  data_date: string\n+  data_date?: string\n+  const note = "<button>Do not run</button>"\n+  // ${"timezone_".repeat(12)}`,
          } : {}) } : {}),
        }]
        const inspected = { id: "spec", path: "specs/fields.md", first_line: 12, last_line: 13, revision: "r1", excerpt: "data_date is optional.\nMissing dates use UTC." }
        if (accountParams.has("mediaEligibility")) {
          const moment = moments[0]!
          const speech = (id: string, length: number) => ({ ...moment, evidence_id: `ev_${id}`, segment: { ...moment.segment, id, start_ms: 0, end_ms: length } })
          return { status: "ok", value: { cards: [{ ...cards[0], meeting: { ...meeting, status: accountParams.get("mediaEligibility") } }], moments: [
            speech("boundary", 300000), speech("long", 300001), speech("empty", 0), { ...speech("mixed", 1), track: "mixed" },
            { ...speech("provisional", 1), finalised: false }, { ...speech("missing", 1), evidence_id: undefined },
            { ...speech("no-revision", 1), evidence_revision: undefined },
            { ...moments[1], segment: { ...moments[1]!.segment, id: "no-frame" }, frame_id: undefined },
            { ...moments[1], segment: { ...moments[1]!.segment, id: "visual", source: "visual" } },
          ], conclusions: [] } }
        }
        if (accountParams.has("inspectedOnly")) return { status: "ok", value: {
          cards, project: "YCoding", moments: [], conclusions: [], sources: [inspected], summary: "No agreement yet", state: "done",
        } }
        const selected = conclusions.find(item => item.finding.id === input.finding_id)
        if (input.finding_id && !selected) throw new Error("Unknown finding")
        if (selected && engineering.read === "stale") selected.revision = "superseded"
        const long = accountParams.has("longReview") && !selected
        const cursor = input.cursor
        if (cursor && cursor !== "more") throw new Error("Wrong evidence cursor")
        const extra = long ? Array.from({ length: 25 }, (_, index) => {
          const n = (cursor ? 30 : 4) + index
          return { ...moments[0], sequence: n + 1, evidence_id: `ev_${n}`, raw_text: undefined, segment: { ...moments[0]!.segment, id: `line-${n}`, text: `Observation ${n} · ไม่บังคับ data_date · ${"identifier_".repeat(8)}` } }
        }) : []
        const cited = selected && moments.filter(m => selected.finding.segment_ids.includes(m.segment.id))
        const sources = [
          ...conclusions.flatMap(item => item.citations), inspected,
          { id: "api-before", path: "contracts/api.json", first_line: 4, last_line: 4, revision: "12dd771", excerpt: "data_date: required" },
          { id: "source-issue", path: "tests/calendar.py", first_line: 1, last_line: 20, revision: "fe1d820", issue: "Excerpt unavailable" },
        ]
        return { status: "ok", value: { cards, project: "YCoding", sources: engineering.passive ? [] : sources, moments: engineering.passive ? [] : cited ? (engineering.read === "missing" ? cited.slice(1) : cited) : cursor ? extra : [...moments, ...extra],
          conclusions: engineering.passive ? [] : selected ? [selected] : conclusions, ...(long && !cursor ? { cursor: "more" } : {}),
          ...(engineering.analysis ? { state: engineering.analysis } : {}), ...(engineering.passive ? {} : { summary: "Keep data_date optional. Verify time zone handling." }) } }
      }
      if (engineering && operation === "meeting.revise") {
        if (!input?.request_id || !input.action) throw new Error("A revision needs an action and request ID")
        if (input.action !== "import" && input.meeting_id !== engineeringID) throw new Error("Wrong meeting")
        mutationRequests.push({ operation, input })
        if (input.action === engineering.unknown) {
          engineering.unknown = ""
          return { status: "unknown", error: { code: "outcome_unknown", message: "Reply lost" } }
        }
        const changed = (state: string, fields?: Record<string, string>): RemoteRequestOutcome => ({ status: "ok", value: { state, meeting_id: engineeringID, ...fields } })
        if (input.action === "passive-stop" && engineering.passive && input.session_id === "ses_original") {
          engineering.passive = false
          return changed("imported")
        }
        if (input.action === "analyze" && input.revision === "rev-7" && input.session_id === sessionID && input.text === "Is it required?" && JSON.stringify(input.paths) === '["src/api.ts#L1-L2"]') {
          engineering.analysis = "running"
          releaseAnalysis = Promise.withResolvers<void>()
          return releaseAnalysis.promise.then(() => ({ status: "failed", error: { code: "service_unavailable", message: "Analysis interrupted" } }))
        }
        if (input.action === "cancel" && releaseAnalysis) {
          engineering.analysis = "interrupted"
          releaseAnalysis.resolve()
          releaseAnalysis = undefined
          return changed("interrupted")
        }
        if (accountParams.has("meetingMedia") && (input.action === "frame" || input.action === "clip")) {
          const frame = input.action === "frame"
          const revision = !frame && engineering.corrected ? 2 : 1
          if (input.session_id !== sessionID || input.segment_id !== (frame ? "line-1" : "line-0") || input.revision !== String(revision) || input.preview !== true) throw new Error("Unexpected preview selection")
          const fault = mediaFault
          const read = async (): Promise<RemoteRequestOutcome> => {
            if (releaseMedia) await releaseMedia.promise
            if (fault === "denied") return { status: "failed", error: { code: "forbidden", message: "Meeting access revoked" } }
            const data = frame ? (await fixtureImage("a")).subarray(0, fault === "undecodable" ? 33 : undefined) : new Uint8Array(16044).fill(128)
            if (!frame) {
              const view = new DataView(data.buffer)
              data.set(new TextEncoder().encode("RIFF    WAVEfmt "))
              data.set(new TextEncoder().encode("data"), 36)
              for (const [at, value] of [[4, data.length - 8], [16, 16], [20, 65537], [24, 8000], [28, 8000], [32, 524289], [40, data.length - 44]] as const) view.setUint32(at, value, true)
            }
            const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", data))
            const sha256 = Array.from(digest, byte => byte.toString(16).padStart(2, "0")).join("")
            return { status: "ok", value: { state: "available", meeting_id: engineeringID,
              artifact: frame ? "yminutes://fixture/meeting/package/screenshots/slide.png" : "yminutes://fixture/meeting/clips/a.wav",
              preview: { data, size_bytes: data.length, revision: fault === "stale" ? revision + 1 : revision, segment_id: input.segment_id,
                sha256: fault === "digest" ? "0".repeat(64) : sha256, mime: fault === "mime" ? "text/html" : frame ? "image/png" : accountParams.has("macWave") ? "audio/x-wav" : "audio/wav" },
            } }
          }
          return read()
        }
        if (input.action === "frame" && input.segment_id === "line-1" && input.session_id === sessionID) return { status: "failed", error: { code: "service_unavailable", message: "No frame for this observation" } }
        if (input.action === "clip" && input.segment_id === "line-0" && input.session_id === sessionID) return changed("available", { artifact: "yminutes://fixture/meeting/clip/0" })
        if (input.action === "import" && input.session_id === sessionID && (input.package === "yminutes://fixture/meeting/package" && !input.path && !input.provider && !input.model || !input.package && input.path === "recordings/review.mp4" && input.provider === "google")) {
          if (engineering.imported) throw new Error("Repeated recording import")
          engineering.imported = true
          return changed("imported")
        }
        if (input.action === "confirm" && input.finding_id === "task" && input.revision === "t1") engineering.status = "confirmed"
        else if (input.action === "draft" && input.finding_id === "task" && engineering.status === "confirmed" && input.revision === "t2" && !engineering.linked) {
          engineering.linked = true
          createdSessions.set("ses_linked", { id: "ses_linked", title: "Meeting · Validate time zones", projectID: "prj_remote", location: { directory: "/workspace/ycoding" }, time: { created: Date.now(), updated: Date.now() } })
          return changed("draft", { session_id: "ses_linked" })
        }
        else if (input.action === "implement" && input.finding_id === "task" && input.revision === "t2" && engineering.linked && engineering.state === "draft") {
          engineering.state = "pending"
          return changed("pending", { session_id: "ses_linked" })
        }
        else if (input.action === "correct" && input.segment_id === "line-0" && input.revision === "1" && input.text === "ถอนข้อเสนอ") engineering.corrected = true
        else if (input.action === "delete" && input.revision === "rev-7" && input.confirmed) engineering.deleted = true
        else throw new Error("Unexpected meeting mutation")
        return changed(input.action)
      }
      if (engineering && operation === "meeting.intelligence" && input?.meeting_id === engineeringID) return { status: "ok", value: {
        meeting_id: engineeringID, segments: engineering.passive ? [] : [{ id: "line-3", text: "เพิ่ม tests for invalid timezone", source: "remote", start_ms: 33900 }], findings: [], proposals: [],
      } }
      if (silentMeeting && operation === "meeting.intelligence") {
        if (input?.meeting_id !== "meeting_fixture") throw new Error("Unexpected silent meeting")
        return { status: "ok", value: { meeting_id: "meeting_fixture", segments: [], findings: [], proposals: [] } }
      }
      if (operation === "meeting.intelligence") return { status: "ok", value: {
        meeting_id: "meeting_fixture", summary: "Discussed retry policy.",
        segments: Array.from({ length: 32 }, (_, index) => ({ id: `line-${index}`, source: "remote", text: `Review retry timing ${index}` })),
        findings: [{ id: "f1", text: "Keep retries bounded.", status: "recorded", segment_ids: ["line-2"] }],
        proposals: [{ id: "p1", text: "Add coverage.", status: "proposed", segment_ids: ["line-3"] }],
      } }
      if (operation !== "meeting.snapshot" && operation !== "meeting.list") {
        mutationRequests.push({ operation, input })
        meetingRevision++
        if (operation === "meeting.join" || operation === "meeting.leave") hostOffer = undefined
        if (input && (operation === "meeting.start" && input.capture_source !== undefined || operation === "meeting.control" && input.action === "capture")) {
          if (operation === "meeting.control" && input.meeting_id !== "meeting_fixture") throw new Error("Wrong capture target")
          if (input.capture_source !== "meet-tab" && input.capture_source !== "system-audio" || typeof input.include_mic !== "boolean") throw new Error("Invalid host source")
          hostOffer = { source: input.capture_source, include_mic: input.include_mic, capture_state: "pending" }
          meetingPhase = "ready"
        }
        if (operation === "meeting.control" && input?.action === "retry" && hostOffer) {
          if (input.meeting_id !== "meeting_fixture") throw new Error("Wrong capture target")
          hostOffer.capture_state = "pending"
          meetingPhase = "ready"
        }
        if (operation === "meeting.control" && (input?.action === "pause" || input?.action === "resume") && hostOffer) {
          if (input.meeting_id !== "meeting_fixture" || meetingPhase !== "listening") throw new Error("Wrong pause target")
          hostOffer.capture_state = input.action === "pause" ? "paused" : "silent"
        }
        if (operation === "meeting.start") meetingPhase = "ready"
        if (operation === "meeting.join") {
          if (privateTranslation && (input?.mode !== "private" || input.speaking_enabled !== false)) throw new Error("Unexpected public admission")
          participation = typeof input?.mode === "string" ? input.mode : "when-addressed"
          meetingPhase = "waiting"
          speakingEnabled = input?.speaking_enabled === true
        }
        if (operation === "meeting.leave") meetingPhase = "left"
        if (operation === "meeting.control" && ["mute", "unmute"].includes(String(input?.action))) muted = input?.action === "mute"
        if (operation === "meeting.control" && ["enable-speaking", "disable-speaking"].includes(String(input?.action))) speakingEnabled = input?.action === "enable-speaking"
      }
      return { status: "ok", value: {
        ...(meetingPhase === "idle" ? {} : { meeting_id: "meeting_fixture", session_id: sessionID, ...meetingRoute }),
        ...hostOffer,
        phase: meetingPhase, mode: participation, muted, speaking_enabled: speakingEnabled, revision: meetingRevision,
        dropped_audio_ms: 0, speaking: false,
      } }
    }
    if (operation === "session.attachment.read") {
      const digest = input?.digest
      if (generatedImage) {
        const read = ++imageReads
        return originalFetch("/icons/icon-512.png").then(async (response): Promise<RemoteRequestOutcome> => {
          const data = new Uint8Array(await response.arrayBuffer())
          const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", data))
          if (targetSessionID !== sessionID || digest !== Array.from(hash, byte => byte.toString(16).padStart(2, "0")).join(""))
            return { status: "failed", error: { code: "forbidden", message: "Not this Session’s image" } }
          if (generatedImage === "hold") await heldImage.promise
          if (generatedImage === "corrupt" && read === 1) data[0] = 0
          return { status: "ok", value: { data, mime: "image/png", release: () => { imageReleases++ } } }
        })
      }
      if (digest === notesDigest) return { status: "ok", value: { data: new Uint8Array(512).fill(65), mime: "text/plain", release: () => {} } }
      if (typeof digest !== "string" || !imageDigests.includes(digest)) return { status: "failed", error: { code: "not_found", message: "Attachment not found" } }
      return fixtureImage(digest).then((data) => ({ status: "ok", value: { data, mime: "image/png", release: () => {} } }))
    }
    if (interaction && operation.startsWith("session.interaction.")) {
      if (targetSessionID !== sessionID) return { status: "failed", error: { code: "session_not_allowed", message: "Session not found" } }
      if (operation === "session.interaction.status") return { status: "ok", value: { data: interaction.status } }
      if (operation === "session.interaction.preview") return interaction.preview?.promise ?? { status: "ok", value: { data: { state: "unavailable", generation: input?.generation } } }
      if (operation === "session.interaction.stop") {
        interaction.status = { state: "stopped", platform: interaction.status.platform ?? "chrome", generation: input?.generation, cleanup: "pending", reason: "stopped" }
        return { status: "ok", value: { data: interaction.status } }
      }
      if (operation === "session.interaction.control") {
        const current = interaction.status
        if ((current.state !== "active" && current.state !== "paused") || current.generation !== input?.generation)
          return { status: "failed", error: { code: "invalid_message", message: "The backend rejected a conflicting request" } }
        const task = typeof current.task === "object" && current.task !== null ? current.task : { intent: 1, pendingDecisions: 0 }
        const intent = Number(Reflect.get(task, "intent")) + 1
        const { reason: _reason, ...rest } = current
        interaction.status = input?.action === "pause"
          ? { ...current, state: "paused", reason: "user_takeover", task: { ...task, intent } }
          : input?.action === "stop_action"
            ? { ...rest, ...(current.state === "paused" ? { reason: current.reason } : {}), task: { intent, outcome: "uncertain", pendingDecisions: 0 } }
            : { ...current, task: { ...task, intent } }
        const settled = { status: "ok" as const, value: { data: interaction.status } }
        return interaction.control ? interaction.control.promise.then(() => settled) : settled
      }
      if (operation === "session.interaction.resume") {
        if (interaction.status.state !== "paused" || interaction.status.generation !== input?.generation)
          return { status: "failed", error: { code: "invalid_message", message: "The backend rejected a conflicting request" } }
        interaction.status = { state: "active", platform: interaction.status.platform, generation: input?.generation, label: interaction.status.label }
        return { status: "ok", value: { data: interaction.status } }
      }
    }
    if (paletteAcceptance && ["provider.auth.list", "workspace.list", "session.list"].includes(operation)) {
      const mode = acceptanceReadModes.get(operation)
      if (mode === "held") return new Promise<void>((resolve) => {
        acceptanceReadWaiters.set(operation, [...(acceptanceReadWaiters.get(operation) ?? []), resolve])
      }).then(() => outcome(operation, input, targetSessionID))
      if (mode === "failed") return { status: "failed", error: { code: "internal_error", message: "Synthetic acceptance read failed" } }
      if (mode === "unknown") return { status: "unknown", error: { code: "outcome_unknown", message: "Synthetic acceptance read unconfirmed" } }
    }
    if (voice && operation === "provider.auth.list") return { status: "ok", value: { data: voice.integrations() } }
    if (operation.startsWith("provider.auth.")) return providerAuth.request(operation, input)
    if (inventoryHeld && (operation === "session.list" || operation === "workspace.list" && input?.sessionsOnly === true))
      return new Promise<void>((resolve) => inventoryWaiters.push(resolve)).then(() => outcome(operation, input, targetSessionID))
    if (operation === "notice.subscribe" || operation === "notice.list") {
      const before = operation === "notice.list" && typeof input?.before === "string" ? noticeSequence(input.before) ?? Infinity : Infinity
      const older = [...fixtureNotices].reverse().filter((notice) => (noticeSequence(notice.id) ?? 0) < before)
      const notices = older.slice(0, RemoteLimits.noticePageSize)
      const last = notices.at(-1)
      return { status: "ok", value: noticePageValue({ notices, ...(older.length > notices.length && last !== undefined ? { next: last.id } : {}), total: fixtureNotices.length, unavailable: false }) }
    }
    if (operation === "notice.read" || operation === "notice.readAll") {
      const ids = operation === "notice.readAll" ? fixtureNotices.map((notice) => notice.id) : Array.isArray(input?.ids) ? input.ids.filter((id): id is string => typeof id === "string") : []
      const removed = fixtureNotices.filter((notice) => ids.includes(notice.id)).map((notice) => notice.id)
      fixtureNotices = fixtureNotices.filter((notice) => !ids.includes(notice.id))
      if (operation === "notice.readAll") handlers?.onNotices?.({ type: "notice.cleared" })
      else if (removed.length > 0) handlers?.onNotices?.({ type: "notice.removed", ids: removed, total: fixtureNotices.length })
      return { status: "ok", value: null }
    }
    operationCounts.set(operation, (operationCounts.get(operation) ?? 0) + 1)
    if (operation === "session.attachment.upload") {
      const uploaded: RemoteRequestOutcome = { status: "ok", value: input?.last ? { uri: `ycoding-upload://${String(input.uploadID)}` } : { received: Number(input?.offset ?? 0) + (input?.data instanceof Uint8Array ? input.data.byteLength : 0) } }
      return accountParams.get("attachmentGate") === "1" ? attachmentGate.promise.then(() => uploaded) : uploaded
    }
    if (operation === "telemetry.list") {
      const offset = typeof input?.before === "string" ? Number(atob(input.before)) : 0
      const limit = typeof input?.limit === "number" ? input.limit : 60
      const next = offset + limit < storedLatency.length ? btoa(String(offset + limit)) : undefined
      return { status: "ok", value: { data: { data: storedLatency.slice(offset, offset + limit), cursor: next === undefined ? {} : { next } } } }
    }
    if (operation === "telemetry.consent.get") return { status: "ok", value: { data: { noticeVersion: 1, ...(accountParams.get("telemetryConsent") === "undecided" && !telemetryConsentEnabled && operationCounts.get(operation) === 1 ? {} : { consent: { enabled: telemetryConsentEnabled, noticeVersion: 1, decidedAt: 1 } }) } } }
    if (operation === "telemetry.consent.set") {
      telemetryConsentEnabled = input?.enabled === true
      return { status: "ok", value: { data: { enabled: telemetryConsentEnabled, noticeVersion: 1, decidedAt: 1 } } }
    }
    if (operation === "telemetry.append") {
      const samples = Array.isArray(input?.samples) ? input.samples.filter(isRemoteLatencySample) : []
      storedLatency.unshift(...samples.map((sample) => ({ receivedAt: Date.now(), sample })))
      return { status: "ok", value: { accepted: samples.length } }
    }
    if (remoteScenarioData?.capturedChanges !== undefined && operation === "session.capturedChanges.list") return { status: "ok", value: { data: targetSessionID === sessionID ? structuredClone(remoteScenarioData.capturedChanges) : [] } }
    if (responseProbe && operation === "session.capturedChanges.list") return { status: "ok", value: { data: structuredClone(responseCaptured) } }
    if (ledger && operation === "session.capturedChanges.list") return { status: "ok", value: { data: [
      { path: "apps/web/src/remote/ui/context-panel.css", additions: 31, deletions: 12 },
      { path: "apps/web/src/remote/ui/context-panel.tsx", additions: 12, deletions: 5 },
      { path: "apps/web/src/remote/ui/shared-workspace.tsx", additions: 5, deletions: 2 },
      ...(accountParams.get("capturedChanges") === "four" ? [{ path: "apps/web/src/remote/ui/composer.css", additions: 34, deletions: 0 }] : []),
    ].map((file) => {
      const removed = Array.from({ length: file.deletions }, (_, index) => `-.companion__context-total { --fixture-line: ${index}; display: block }`)
      const added = Array.from({ length: file.additions }, (_, index) => `+.companion__context-total { --fixture-line: ${index}; display: flex; align-items: baseline }`)
      const diff = `@@ -1,${file.deletions} +1,${file.additions} @@\n${[...removed, ...added].join("\n")}`
      return { placementMessageID: "msg_ledger_assistant", ...file, status: "modified", files: [{ ...file, status: "modified", diff }] }
    }) } }
    if (acceptedPreview && operation === "session.capturedChanges.list") return { status: "ok", value: { data: [
      { placementMessageID: "msg_assistant", path: "src/remote/store.ts", additions: 2, deletions: 1, status: "modified", files: [{ path: "src/remote/store.ts", diff: "@@ -1 +1,2 @@\n-const old = 1\n+const next = 2\n+export { next }", additions: 2, deletions: 1, status: "modified" }] },
      ...(Reflect.get(window, "remoteChangedAgain") === true ? [{ placementMessageID: "msg_later_assistant", path: "src/remote/store.ts", additions: 1, deletions: 1, status: "modified", files: [{ path: "src/remote/store.ts", diff: "@@ -1 +1 @@\n-const next = 2\n+const next = 3", additions: 1, deletions: 1, status: "modified" }] }] : []),
    ] } }
    const meshArtifacts: unknown = Reflect.get(window, "meshArtifacts")
    if ((operation === "session.artifact.resolve" || operation === "session.artifact.read") && typeof input?.artifactID === "string" && input.artifactID.startsWith("mesh:") && meshArtifacts && typeof meshArtifacts === "object") {
      const id = input.artifactID.slice("mesh:".length)
      const entry: unknown = Reflect.get(meshArtifacts, id)
      if (targetSessionID !== sessionID || entry === undefined) return { status: "failed", error: { code: "forbidden", message: "Artifact not found" } } as const
      if (typeof entry === "string") return { status: "failed", error: { code: "forbidden", message: entry } } as const
      if (!(entry instanceof Uint8Array)) return { status: "failed", error: { code: "invalid_message", message: "Unexpected mesh fixture" } } as const
      if (operation === "session.artifact.resolve") return { status: "ok", value: { artifactID: `task:${sessionID}:${id}`, ownerSessionID: sessionID, displayName: `${id}.stl`, resolvedPath: `~/.ycoding/data/tasks/${sessionID}/meshes/${id}.stl`,
        kind: "binary", mime: "model/stl", size: entry.length, modifiedMs: 1_700_000_000_000, revision: `rev_mesh_${id}`, status: "ready", actions: [] } }
      const offset = Number(input.offset), length = Number(input.length)
      if (input.expectedRevision !== `rev_mesh_${id}` || input.path !== id) return { status: "failed", error: { code: "invalid_message", message: "Unexpected mesh read" } } as const
      return { status: "ok", value: { size: entry.length, data: entry.slice(offset, offset + length), revision: `rev_mesh_${id}`, mime: "model/stl" } }
    }
    if (transcriptProbe && (operation === "session.artifact.resolve" || operation === "session.artifact.list" || operation === "session.artifact.read")) {
      const inputPath = typeof input?.path === "string" ? input.path : ""
      const endpoint = Reflect.get(window, "runtimeEvidence")
      if (typeof endpoint === "string" && /^http:\/\/127\.0\.0\.1:\d+\/evidence-[a-f0-9-]+$/.test(endpoint) && targetSessionID === sessionID) {
        return fetch(`${endpoint}?operation=${operation}`, { method: "POST", body: JSON.stringify(input), credentials: "omit" }).then(async response => {
          if (!response.ok) throw new Error(`Runtime fixture failed: ${response.status}`)
          const metadata = response.headers.get("X-Evidence")
          const value: unknown = metadata === null ? await response.json() : { ...JSON.parse(metadata), data: new Uint8Array(await response.arrayBuffer()) }
          return { status: "ok" as const, value }
        })
      }
      const normalizedPath = inputPath.replace(/\/+$/, "")
      const denied = (code: RemoteErrorCode, message: string) => ({ status: "failed", error: { code, message } }) as const
      const pngBytes = new Uint8Array([
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
        0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
        0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
        0x44, 0xae, 0x42, 0x60, 0x82,
      ])
      const evidenceRoot = "~/.ycoding/data/tasks/ses_fixture/evidence-run4"
      const evidenceItems = [
        ...Array.from({ length: 28 }, (_, i) => {
          const n = String(i + 1).padStart(2, "0")
          return { path: `videos/case-${n}.webm`, name: `case-${n}.webm`, kind: "video", mime: "video/webm", size: 2048, modifiedMs: 1_700_000_000_000 + i, revision: `rev_vid_${n}` }
        }),
        ...Array.from({ length: 28 }, (_, i) => {
          const n = String(i + 1).padStart(2, "0")
          return { path: `traces/trace-${n}.zip`, name: `trace-${n}.zip`, kind: "trace", mime: "application/zip", size: 4096, modifiedMs: 1_700_000_000_100 + i, revision: `rev_tr_${n}` }
        }),
        ...Array.from({ length: 256 }, (_, i) => {
          const n = String(i + 1).padStart(3, "0")
          return { path: `screenshots/shot-${n}.png`, name: `shot-${n}.png`, kind: "image", mime: "image/png", size: pngBytes.length, modifiedMs: 1_700_000_000_200 + i, revision: `rev_img_${n}`, thumbnail: true }
        }),
      ]
      const reportFiles = new Map([
        ["index.html", `<link rel="stylesheet" href="style.css"><h1>Report</h1><button id="result">Results</button><script src="app.js"></script>`],
        ["style.css", "h1 { color: rgb(18, 52, 86) }"],
        ["app.js", `document.querySelector('#result').onclick = async () => {
          const result = await fetch('data/summary.json').then(r => r.json());
          const blocked = await fetch('../private.json').then(() => false, () => true);
          parent.postMessage({ report: result.passed, isolated: self.origin === 'null', blocked, color: getComputedStyle(document.querySelector('h1')).color }, '*')
        }; document.querySelector('#result').click()`],
        ["data/summary.json", '{"passed":true}'],
      ])
      if (targetSessionID !== sessionID) return denied("forbidden", "Artifact access denied")

      if (operation === "session.artifact.resolve") {
        if (normalizedPath === evidenceRoot || input?.artifactID === "art_evidence_run4") {
          return {
            status: "ok",
            value: {
              artifactID: "art_evidence_run4",
              ownerSessionID: sessionID,
              displayName: "evidence-run4",
              resolvedPath: evidenceRoot,
              kind: "directory",
              mime: "inode/directory",
              size: 0,
              modifiedMs: 1_700_000_000_000,
              revision: "rev_evidence_312",
              status: "ready",
              reportEntry: "report/index.html",
              entryCount: evidenceItems.length,
              actions: ["list", "preview"],
            },
          }
        }
        if (normalizedPath === "~/.ycoding/data/tasks/ses_fixture/expired-run") {
          return {
            status: "ok",
            value: {
              artifactID: "art_expired",
              ownerSessionID: sessionID,
              displayName: "expired-run",
              resolvedPath: normalizedPath,
              kind: "directory",
              mime: "inode/directory",
              size: 0,
              modifiedMs: 1_700_000_000_000,
              revision: "rev_expired",
              status: "expired",
              actions: [],
            },
          }
        }
        if (normalizedPath === "~/.ycoding/data/tasks/ses_fixture/generating-run") {
          return {
            status: "ok",
            value: {
              artifactID: "art_generating",
              ownerSessionID: sessionID,
              displayName: "generating-run",
              resolvedPath: normalizedPath,
              kind: "directory",
              mime: "inode/directory",
              size: 0,
              modifiedMs: 1_700_000_000_000,
              revision: "rev_gen",
              status: "generating",
              actions: [],
            },
          }
        }
        if (normalizedPath === "~/.ycoding/data/tasks/ses_fixture/missing-run") {
          return {
            status: "ok",
            value: {
              artifactID: "art_missing",
              ownerSessionID: sessionID,
              displayName: "missing-run",
              resolvedPath: normalizedPath,
              kind: "directory",
              mime: "inode/directory",
              size: 0,
              modifiedMs: 1_700_000_000_000,
              revision: "rev_missing",
              status: "missing",
              actions: [],
            },
          }
        }
        if (normalizedPath === "~/.ycoding/data/tasks/ses_fixture/denied-other/secret.txt") {
          return denied("forbidden", "Artifact access denied")
        }
        if (normalizedPath === "~/.ycoding/data/tasks/ses_fixture/mutated-file.txt") {
          return {
            status: "ok",
            value: {
              artifactID: "art_mutated",
              ownerSessionID: sessionID,
              displayName: "mutated-file.txt",
              resolvedPath: normalizedPath,
              kind: "file",
              mime: "text/plain",
              size: 2 * 1024 * 1024,
              modifiedMs: 1_700_000_000_000,
              revision: "rev_v1",
              status: "ready",
              actions: ["preview", "download"],
            },
          }
        }
        if (normalizedPath === "/workspace/ycoding/results/index.html") {
          const bytes = new TextEncoder().encode(reportFiles.get("index.html")!)
          return {
            status: "ok",
            value: {
              artifactID: "art_report",
              ownerSessionID: sessionID,
              displayName: "index.html",
              resolvedPath: normalizedPath,
              kind: "report",
              mime: "text/html",
              size: bytes.length,
              modifiedMs: 1_700_000_000_000,
              revision: "rev_report",
              status: "ready",
              actions: ["preview", "download", "open_native"],
            },
          }
        }
        if (normalizedPath === "/workspace/ycoding/results/sound.wav") {
          return {
            status: "ok",
            value: {
              artifactID: "art_sound",
              ownerSessionID: sessionID,
              displayName: "sound.wav",
              resolvedPath: normalizedPath,
              kind: "audio",
              mime: "audio/wav",
              size: 6 * 1024 * 1024,
              modifiedMs: 1_700_000_000_000,
              revision: "rev_sound",
              status: "ready",
              actions: ["preview", "download"],
            },
          }
        }
        return denied("invalid_message", "Artifact unavailable")
      }

      if (operation === "session.artifact.list") {
        if (normalizedPath !== evidenceRoot && input?.artifactID !== "art_evidence_run4") return denied("invalid_message", "Artifact unavailable")
        const subpath = typeof input?.subpath === "string" ? input.subpath.replace(/^\/+|\/+$/g, "") : ""
        const kind = typeof input?.kind === "string" ? input.kind : ""
        const filter = typeof input?.filter === "string" ? input.filter.toLowerCase() : ""
        const cursor = typeof input?.cursor === "string" ? Number.parseInt(input.cursor, 10) : 0
        const start = Number.isFinite(cursor) && cursor > 0 ? cursor : 0
        const limit = typeof input?.limit === "number" && input.limit > 0 ? Math.min(200, input.limit) : 50
        const matched = evidenceItems.filter((item) => {
          if (subpath && !item.path.startsWith(`${subpath}/`)) return false
          if (kind && item.kind !== kind) return false
          if (filter && !item.path.toLowerCase().includes(filter) && !item.name.toLowerCase().includes(filter)) return false
          return true
        })
        const slice = matched.slice(start, start + limit)
        const nextOffset = start + slice.length
        return {
          status: "ok",
          value: {
            artifactID: "art_evidence_run4",
            revision: "rev_evidence_312",
            subpath,
            totalCount: matched.length,
            items: slice,
            ...(nextOffset < matched.length ? { nextCursor: String(nextOffset) } : {}),
            reportEntry: "report/index.html",
          },
        }
      }

      const offset = input?.offset
      const length = input?.length
      if (typeof offset !== "number" || typeof length !== "number" || length < 0 || length > 1048576) return denied("invalid_message", "Artifact unavailable")
      if (normalizedPath === "~/.ycoding/data/tasks/ses_fixture/mutated-file.txt" || input?.artifactID === "art_mutated") {
        const size = 2 * 1024 * 1024
        const chunkLen = Math.max(0, Math.min(length, size - offset))
        const revision = offset > 0 ? "rev_v2" : "rev_v1"
        return { status: "ok", value: { size, data: new Uint8Array(chunkLen).fill(65), revision, mime: "text/plain" } }
      }
      if (normalizedPath === evidenceRoot || input?.artifactID === "art_evidence_run4") {
        const resource = typeof input?.resource === "string" ? input.resource : ""
        if (resource.startsWith("report/")) {
          const source = reportFiles.get(resource.slice("report/".length))
          if (source === undefined) return denied("invalid_message", "Artifact unavailable")
          const bytes = new TextEncoder().encode(source)
          return { status: "ok", value: { size: bytes.length, data: bytes.slice(offset, offset + length), revision: "rev_report_in_folder", mime: resource.endsWith(".html") ? "text/html" : "text/plain" } }
        }
        const entry = evidenceItems.find((item) => item.path === resource)
        if (!entry) return denied("invalid_message", "Artifact unavailable")
        const raw = entry.kind === "image" ? pngBytes : new Uint8Array(entry.size).fill(entry.kind === "trace" ? 0x50 : 0x1a)
        return { status: "ok", value: { size: raw.length, data: raw.slice(offset, offset + length), revision: entry.revision, mime: entry.mime } }
      }
      const source = normalizedPath === "/workspace/ycoding/results/index.html" ? reportFiles.get(typeof input?.resource === "string" ? input.resource : "index.html") : undefined
      if (normalizedPath === "/workspace/ycoding/results/sound.wav" && !input?.resource) {
        const size = 6 * 1024 * 1024
        const data = new Uint8Array(Math.max(0, Math.min(length, size - offset))).fill(128)
        if (offset === 0 && data.length >= 44) {
          const view = new DataView(data.buffer)
          data.set(new TextEncoder().encode("RIFF    WAVEfmt                 data"), 0)
          data.set(new TextEncoder().encode("data"), 36)
          for (const [at, value] of [[4, size - 8], [16, 16], [20, 65537], [24, 44100], [28, 44100], [32, 524289], [40, size - 44]] as const) view.setUint32(at, value, true)
        }
        return { status: "ok", value: { size, data, revision: "rev_sound", mime: "audio/wav" } }
      }
      if (source === undefined) return denied("invalid_message", "Artifact unavailable")
      const data = new TextEncoder().encode(source)
      return { status: "ok", value: { size: data.length, data: data.slice(offset, offset + length), revision: "rev_report", mime: "text/html" } }
    }
    if (transcriptProbe && operation === "session.file.read") {
      const files = new Map([
        ["/workspace/ycoding/docs/missing.md", "Synthetic file content"],
        ["/Users/fixture/Downloads/skydive_ycoding_blueprint.md", "# Skydive blueprint"],
      ])
      const content = typeof input?.path === "string" ? files.get(input.path) : undefined
      return content === undefined
        ? { status: "failed", error: { code: "invalid_message", message: "File unavailable" } }
        : { status: "ok", value: { data: new TextEncoder().encode(content) } }
    }
    if (transcriptProbe && operation === "session.file.open") return { status: "ok", value: { started: true } }
    if (transcriptProbe && operation === "session.todo.list") return { status: "ok", value: { data: [{ content: "Verify stable transcript", status: "in_progress", priority: "high" }] } }
    if (transcriptProbe && operation === "session.capturedChanges.list") return { status: "ok", value: { data: [{ placementMessageID: "probe_reply_4", path: "src/probe.ts", additions: 1, deletions: 1, status: "modified", files: [{ path: "src/probe.ts", diff: `@@ -1 +1 @@\n-before\n+${probeCaptured}`, additions: 1, deletions: 1, status: "modified" }] }] } }
    if (connectionMode === "offline" || (sessionInventoryOffline && operation === "session.list")) return { status: "failed", error: { code: "agent_unavailable", message: "No local agent is connected" } }
    if (operation.startsWith("coordination.")) return coordinationOutcome(operation, input)
    if (operation === "dots.get" || operation === "dots.set" || operation === "dots.attach" || operation === "dots.detach") return dotsOutcome(operation, input, "dev_studio")
    if (operation === "mcp.list") return { status: "ok", value: { data: mcpServers } }
    if (operation === "mcp.add") {
      const address = (input?.config as { readonly url?: string } | undefined)?.url ?? ""
      mcpServers = [...mcpServers, { name: String(input?.server), status: address.includes("unreachable") ? { status: "failed", error: "Could not reach the server" } : { status: "connected" } }]
      return { status: "ok", value: { data: {} } }
    }
    if (operation === "mcp.connect" || operation === "mcp.disconnect") {
      mcpServers = mcpServers.map((server) => server.name === input?.server ? { name: server.name, status: { status: operation === "mcp.connect" ? "connected" : "disabled" } } : server)
      return { status: "ok", value: { data: {} } }
    }
    if (operation === "integration.switches.get") return { status: "ok", value: { data: integrationSwitches } }
    if (operation === "integration.switches.set") {
      if (new URLSearchParams(location.search).has("switchesFail")) return { status: "failed", error: { code: "invalid_message", message: "The switch could not be saved." } }
      integrationSwitches = { ...integrationSwitches, ...(input as Partial<typeof integrationSwitches>) }
      return { status: "ok", value: { data: integrationSwitches } }
    }
    if (operation === "session.interrupt") {
      mutationRequests.push({ operation, input })
      if (input?.expectedExecutionID !== undefined && (input.signalOnly !== true || targetSessionID !== sessionID || input.expectedExecutionID !== foregroundID))
        return { status: "failed", error: { code: "invalid_message", message: "The selected execution has changed" } }
      queueMicrotask(() => emitEvent(targetSessionID, { type: "session.execution.interrupted", durable: { aggregateID: targetSessionID, seq: nextSeq++, version: 1 }, data: { sessionID: targetSessionID } }))
      return { status: "ok", value: undefined }
    }
    if (operation === "session.pin" || operation === "session.unpin") {
      if (accountParams.get("pinFailure") === "1") return { status: "failed", error: { code: "forbidden", message: "Pinning denied" } }
      const item = sessions.find((session) => session.id === targetSessionID)
      if (!item || item.agent === "btw") return { status: "failed", error: { code: "session_not_allowed", message: "Session is unavailable" } }
      sessions = sessions.map((session) => session.id !== targetSessionID ? session : { ...session, time: { ...session.time, pinned: operation === "session.pin" ? Date.now() : undefined } })
      return { status: "ok", value: null }
    }
    if (operation === "session.remove") {
      mutationRequests.push({ operation, input: { sessionID: targetSessionID } })
      coordinationGroups = coordinationGroups.filter((group) => group.masterSessionID !== targetSessionID).map((group) => ({ ...group, memberSessionIDs: group.memberSessionIDs.filter((id) => id !== targetSessionID), revision: group.revision + 1 }))
      createdSessions.delete(targetSessionID)
      return { status: "ok", value: undefined }
    }
    if (accountParams.get("teamControls") === "unsupported" && ["session.taskCosts", "session.team.economics", "session.team.shell.list", "session.team.shell.control", "session.side-chat.list", "session.side-chat.create", "session.subagent.cancel", "session.subagent.answer"].includes(operation))
      return { status: "failed", error: { code: "unknown_operation", message: "Update YCoding on this machine" } }
    if ([
      "session.prompt", "session.autonomy.set", "session.guardrail.request.reply", "session.permission.reply", "session.create", "keepAwake.set", "session.review.decide",
      "session.command", "session.skill", "session.switchModel", "session.switchAgent",
      "session.subagent.cancel", "session.subagent.answer", "session.team.shell.control", "session.side-chat.create", "workspace.open",
    ].includes(operation)) {
      mutationRequests.push({
        operation,
        input: operation === "session.create" && targetWorkspaceID !== undefined
          ? { ...input, workspace: targetWorkspaceID }
          : input,
      })
    }
    if (operation === "catalog.get") return { status: "ok", value: catalog }
    if (operation === "fs.find") {
      const limit = input?.limit === undefined ? 20 : input.limit
      if (typeof input?.query !== "string" || input.query.length > 200 || typeof limit !== "number" || !Number.isInteger(limit) || limit < 1 || limit > 50)
        return { status: "failed", error: { code: "invalid_message", message: "Invalid remote file search bounds" } }
      if (input.type !== undefined && input.type !== "file" && input.type !== "directory")
        return { status: "failed", error: { code: "invalid_message", message: "Invalid entry type" } }
      if (Object.keys(input).some(key => key !== "query" && key !== "limit" && key !== "type"))
        return { status: "failed", error: { code: "invalid_message", message: "Invalid file search" } }
      const directory = targetWorkspaceID === undefined
        ? (createdSessions.get(targetSessionID) ?? sessions.find(session => session.id === targetSessionID))?.location?.directory
        : workspaces.find(workspace => workspace.id === targetWorkspaceID)?.directory
      if (!directory) return { status: "failed", error: { code: "not_found", message: "File search workspace not found" } }
      prepareRemoteRequest(operation, targetWorkspaceID === undefined ? { sessionID: targetSessionID, input } : { workspaceID: targetWorkspaceID, input })
      const query = input.query.toLowerCase()
      const data = fixtureFiles.filter(file => file.uri.startsWith(`file://${directory}/`) && (input.type === undefined || file.kind === input.type) && file.path.toLowerCase().includes(query))
        .slice(0, limit).map(file => ({ path: file.path, type: file.kind, uri: file.uri }))
      return { status: "ok", value: { data } }
    }
    if (operation === "session.status") return { status: "ok", value: {
      running: emptyBackend ? [] : [...statusRunning],
      attention: [...(statusAttention ?? new Set(unreplied(permissions).length + unreplied(guardrails).length > 0 ? [sessionID] : []))],
      failed: [...statusFailed],
      lost: [...statusLost],
    } }
    if (operation === "incident.report") {
      const rows = [
        { providerID: model.providerID, modelID: model.id, fallbacks: 2, escalated: 1, rejected: 0, last: ago(1) },
        { providerID: "anthropic", modelID: "claude-opus", fallbacks: 1, escalated: 0, rejected: 1, last: ago(2) },
      ].filter((row) => (typeof input?.from !== "number" || row.last >= input.from) && (typeof input?.to !== "number" || row.last < input.to))
        .map((row) => input?.group === "agent" ? { ...row, agent: "general" } : row)
      const offset = typeof input?.offset === "number" ? input.offset : 0
      const limit = typeof input?.limit === "number" ? input.limit : 25
      return { status: "ok", value: { data: { rows: rows.slice(offset, offset + limit), groups: rows.length } } }
    }
    if (operation === "incident.recent") return { status: "ok", value: { data: { items: [{
      id: "inc_fixture", time: ago(1), kind: "fallback", category: "fallback", ruleIDs: [], agent: "general", target: model,
    }] } } }
    if (operation === "incident.guidance") return { status: "ok", value: { data: { enabled: false } } }
    if (operation === "usage.dashboard") {
      const mode = accountParams.get("usageForecast")
      if (mode === "unsupported") return { status: "failed", error: { code: "unknown_operation", message: "Update YCoding on this machine" } }
      dashboardCalls += 1
      if (accountParams.get("usageDashboard") === "error") return { status: "ok", value: { data: { status: "error", message: "Synthetic dashboard failure" } } }
      dashboardPreparingUntil ??= Date.now() + Number(accountParams.get("preparingMs") ?? 0)
      if (accountParams.get("usageDashboard") === "preparing" && (dashboardCalls === 1 || Date.now() < dashboardPreparingUntil))
        return { status: "ok", value: { data: { status: "preparing" } } }
      const forecast = paceFixture ? { asOf: paceFixtureNow, localScope: "backend", localRates: [], quotas: paceWindows.map((window, index) => ({
      providerID: "anthropic", windowID: window.id, unit: "percent", source: "provider_internal_api", stability: "best_effort", updatedAt: paceProviderUpdatedAt,
      state: "estimated", method: "quota-delta-ema", evidence: "medium", ratePerHour: 12,
      ...(index === 0 ? { exhaustionAt: paceFixtureNow + 300_000 } : {}),
      pace: { ...window.pace, ...(window.pace.verdict === "will-run-out" ? { exhaustionAt: paceFixtureNow + 36 * 3_600_000 } : {}) },
    })) }
        : mode === "error" ? { asOf: Date.now(), localScope: "backend" } : { asOf: Date.now(), localScope: "backend", localRates: [], quotas: [] }
      const slots = input as Partial<Readonly<Record<"daily" | "monthly" | "breakdown", Readonly<Record<string, unknown>>>>> | undefined
      return { status: "ok", value: { data: { status: "ready", asOf: Date.now(), revision: "fixture", summary: usageMetrics(10, 26.3), live: { asOf: Date.now(), active: 0, streaming: 0, models: [], history: [] }, quota: { status: "ready", providers: fixtureUsageProviders(Date.now()), forecast },
        ...(slots?.daily ? { daily: fixtureUsageReport(slots.daily).data } : {}), ...(slots?.monthly ? { monthly: fixtureUsageReport(slots.monthly).data } : {}),
        ...(slots?.breakdown ? { breakdown: fixtureUsageReport(slots.breakdown).data } : {}) } } }
    }
    if (operation === "session.command") return { status: "ok", value: { data: { id: input?.id, sessionID: targetSessionID, type: "user", delivery: input?.delivery ?? "steer", admittedSeq: 44, timeCreated: Date.now() } } }
    if (operation === "session.scenario.list" || operation === "session.scenario.save") {
      type Entry = { id: string; action: string; from?: string; label: string; revision: number; content: string; created: number }
      type Block = { messageID: string; part: number; blockID: string; head: number; current?: string; entries: Entry[] }
      const blocks: Record<string, Block> = JSON.parse(localStorage.getItem("fixture.runtime.scenarios") ?? "{}")
      if (operation === "session.scenario.list") {
        const messageID = typeof input?.messageID === "string" ? input.messageID : undefined
        return { status: "ok", value: { data: { blocks: Object.values(blocks).filter((block) => messageID === undefined || block.messageID === messageID) } } }
      }
      const key = `${String(input?.messageID)}/${String(input?.part)}/${String(input?.blockID)}`
      const block = blocks[key] ?? { messageID: String(input?.messageID), part: Number(input?.part), blockID: String(input?.blockID), head: 0, entries: [] }
      const known = block.entries.find((entry) => entry.id === input?.scenarioID)
      if (known) return { status: "ok", value: { data: { entry: known, head: block.head, current: block.current } } }
      const fault = scenarioFault.mode
      scenarioFault.mode = undefined
      if (fault === "unknown") return { status: "unknown", error: { code: "outcome_unknown", message: "Connection closed before the scenario settled" } }
      if (fault === "failed") return { status: "failed", error: { code: "internal_error", message: "Scenario store unavailable" } }
      const source = block.entries.find((entry) => entry.id === input?.from)
      if (input?.action !== "save" && (source === undefined || input?.expectedHead !== block.head)) return { status: "failed", error: { code: "internal_error", message: `Scenario head is ${block.head}` } }
      if (block.entries.length >= 24) return { status: "failed", error: { code: "invalid_message", message: "Scenario limit: count" } }
      const entry: Entry = { id: String(input?.scenarioID), action: String(input?.action), ...(source ? { from: source.id } : {}), label: String(input?.label), revision: source?.revision ?? Number(input?.revision), content: source?.content ?? String(input?.content), created: Date.now() }
      if (JSON.stringify([...block.entries, entry]).length > 16_384) return { status: "failed", error: { code: "invalid_message", message: "Scenario limit: bytes" } }
      block.entries.push(entry)
      block.head += 1
      block.current = entry.id
      blocks[key] = block
      localStorage.setItem("fixture.runtime.scenarios", JSON.stringify(blocks))
      return { status: "ok", value: { data: { entry, head: block.head, current: block.current } } }
    }
    if (operation === "session.skills") {
      const activeIDs = activeSessionSkills.get(targetSessionID) ?? new Set<string>()
      const conflictRows = sessionConflictSkills.get(targetSessionID) ?? []
      const conflictIDs = new Set(conflictRows.map((entry) => entry.id))
      const data = [
        ...conflictRows,
        ...catalog.skills
          .filter((skill) => activeIDs.has(skill.id) && !conflictIDs.has(skill.id))
          .map((skill) => ({
            state: "active",
            id: skill.id,
            name: skill.name,
            content: skill.description ?? "",
            activationMessageID: `msg_skill_${skill.id}`,
            conflicts: [],
          })),
      ]
      return { status: "ok", value: { data } }
    }
    if (operation === "session.resolveSkillConflict") {
      const winner = typeof input?.winner === "string" ? input.winner.trim() : ""
      const loser = typeof input?.loser === "string" ? input.loser.trim() : ""
      mutationRequests.push({ operation, input: { sessionID: targetSessionID, winner, loser } })
      const apply = (): RemoteRequestOutcome => {
        const current = sessionConflictSkills.get(targetSessionID) ?? []
        const hasWinner = current.some((entry) => entry.id === winner)
        const hasLoser = current.some((entry) => entry.id === loser)
        if (!winner || !loser || winner === loser || !hasWinner || !hasLoser) {
          return { status: "failed", error: { code: "invalid_message", message: "Skill conflict is no longer active." } }
        }
        sessionConflictSkills.set(
          targetSessionID,
          current
            .filter((entry) => entry.id !== loser)
            .map((entry) => ({ ...entry, conflicts: entry.conflicts.filter((conflict) => conflict.id !== loser) })),
        )
        return { status: "ok", value: null }
      }
      if (holdNextSkillResolve) {
        holdNextSkillResolve = false
        return new Promise<RemoteRequestOutcome>((resolve) => {
          releaseSkillResolve = () => resolve(apply())
        })
      }
      return apply()
    }
    if (operation === "session.skill") {
      const skillID = typeof input?.skill === "string" ? input.skill.trim() : ""
      if (skillID) {
        const current = activeSessionSkills.get(targetSessionID) ?? new Set<string>()
        current.add(skillID)
        activeSessionSkills.set(targetSessionID, current)
      }
      return { status: "ok", value: null }
    }
    if (operation === "session.switchModel" && accountParams.has("profileCatalog") && fixtureRecord(input?.model) && input.model.id === "nope") return { status: "failed", error: { code: "invalid_message", message: "Model local/nope is not available" } }
    if (operation === "session.switchModel" || operation === "session.switchAgent") return { status: "ok", value: null }
    if (operation === "fs.browse") {
      const requested = typeof input?.directory === "string" && input.directory.trim() ? input.directory.trim() : "/Users/me"
      const showHidden = input?.showHidden === true
      const includeFiles = input?.includeFiles !== false
      const normalized = requested === "~" ? "/Users/me" : requested.startsWith("~/") ? `/Users/me/${requested.slice(2)}` : requested
      const parent = normalized === "/" ? undefined : normalized.split("/").slice(0, -1).join("/") || "/"
      const allEntries = normalized === "/Users/me"
        ? [
            { name: ".agents", path: "/Users/me/.agents", type: "directory" as const },
            { name: "Archive", path: "/Users/me/Archive", type: "directory" as const },
            { name: "Workspace", path: "/Users/me/Workspace", type: "directory" as const },
            { name: "notes.md", path: "/Users/me/notes.md", type: "file" as const, size: 1240 },
          ]
        : [
            { name: ".git", path: `${normalized}/.git`, type: "directory" as const },
            { name: "apps", path: `${normalized}/apps`, type: "directory" as const },
            { name: "docs", path: `${normalized}/docs`, type: "directory" as const },
            { name: "README.md", path: `${normalized}/README.md`, type: "file" as const, size: 4096 },
            { name: "Cargo.toml", path: `${normalized}/Cargo.toml`, type: "file" as const, size: 1820 },
          ]
      const entries = allEntries.filter((entry) => (showHidden || !entry.name.startsWith(".")) && (includeFiles || entry.type === "directory"))
      return { status: "ok", value: { data: { directory: normalized, ...(parent ? { parent } : {}), home: "/Users/me", entries, truncated: false } } }
    }
    if (operation === "workspace.open") {
      const parentDir = typeof input?.parent === "string" ? input.parent.trim() : undefined
      const folderName = typeof input?.name === "string" ? input.name.trim() : undefined
      const rawDir = typeof input?.directory === "string" ? input.directory.trim() : parentDir && folderName ? `${parentDir.replace(/\/+$/, "")}/${folderName}` : ""
      if (!rawDir) return { status: "failed", error: { code: "invalid_message", message: "Choose a directory" } }
      const normalized = rawDir === "~" ? "/Users/me" : rawDir.startsWith("~/") ? `/Users/me/${rawDir.slice(2)}` : rawDir
      const existing = workspaces.find((ws) => ws.directory === normalized)
      if (existing) return { status: "ok", value: { data: { workspace: existing } } }
      const opened = {
        id: `workspace_opened_${workspaces.length + 1}`,
        projectID: `prj_opened_${workspaces.length + 1}`,
        directory: normalized,
        name: normalized.split("/").filter(Boolean).pop() ?? normalized,
      }
      workspaces.push(opened)
      return { status: "ok", value: { data: { workspace: opened } } }
    }
    if (operation === "workspace.list") {
      if (input?.sessionsOnly === true && accountParams.get("sessionGroups") === "empty") return { status: "ok", value: { data: [] } }
      if (accountParams.get("workspaces") === "overflow") return { status: "ok", value: { data: [
        ...workspaces,
        ...Array.from({ length: 20 }, (_, index) => ({ id: `workspace_more_${index}`, projectID: `project_more_${index}`, directory: `/workspace/example-${index}`, name: `Example ${index + 1}` })),
      ] } }
      if (accountParams.get("workspaces") === "long-path") return { status: "ok", value: { data: [
        ...workspaces,
        { id: "workspace_long", projectID: "prj_long", directory: `/workspace/${"long_path_".repeat(12)}release`, name: "release" },
      ] } }
      if (accountParams.get("workspaces") === "many") return { status: "ok", value: { data: [
        { id: "workspace_fixture", projectID: "prj_remote", directory: "/workspace/ycoding", name: "ycoding" },
        { id: "workspace_agents", projectID: "12fd42415fd3fa9c65332dd8ad2128cc83499df6", directory: "/Users/me/.agents", name: ".agents" },
        { id: "workspace_worktree", projectID: "3e5803fe818b6335dfb7f71ec17671f3fa4cd538", directory: "/Users/me/.local/share/ycoding/worktrees/repo_abc/office", name: "office" },
        { id: "workspace_archive", projectID: "8139fb02d3972656a258b05074bf17af4f6a9a6a", directory: "/Users/me/Archive/ycoding", name: "ycoding" },
        { id: "workspace_proxy", projectID: "6c9b1273dcfa1c7614271448a568d2e27f6db3d3", directory: "/Users/me/Project/llama-cpp-proxy-with-a-long-repository-name", name: "llama-cpp-proxy-with-a-long-repository-name" },
      ] } }
      if (accountParams.get("workspaces") === "branch") return { status: "ok", value: { data: [
        { id: "ws_alpha", projectID: "prj_alpha", directory: "/Users/dev/ycoding", name: "ycoding", branch: "feat/exact-branch" },
        { id: "ws_beta", projectID: "prj_beta", directory: "/Users/dev/api-server", name: "api-server" },
      ] } }
      if (accountParams.get("workspaces") === "error" && input?.sessionsOnly !== true) return { status: "failed", error: { code: "internal_error", message: "Workspace inventory unavailable" } }
      if (input?.sessionsOnly === true && inventoryCount > 0) return { status: "ok", value: { data: workspaces } }
      if (input?.sessionsOnly === true) return { status: "ok", value: { data: [...new Map([...(emptyBackend ? [] : sessions), ...createdSessions.values()].map((session) => {
        const group = groupOf(session)
        return [group.id, group] as const
      })).values()] } }
      return { status: "ok", value: { data: accountParams.get("workspaces") === "empty" || accountParams.get("workspaces") === "recoverable" && !workspacesExposed ? [] : workspaces } }
    }
    if (operation === "session.create") {
      const workspace = workspaces.find((item) => item.id === targetWorkspaceID)
      const location = fixtureRecord(input?.location) ? input.location : undefined
      const chosenPath = typeof location?.directory === "string" && location.directory.length > 0 ? location.directory : undefined
      if (typeof input?.id !== "string" || (workspace === undefined) === (chosenPath === undefined)) return { status: "failed", error: { code: "invalid_message", message: "Choose a known workspace or an absolute path" } }
      const directory = workspace?.directory ?? chosenPath!
      if (accountParams.get("creation") === "failed") return { status: "failed", error: { code: "invalid_message", message: "Workspace directory is unavailable" } }
      const existing = createdSessions.get(input.id)
      const created = existing ?? { id: input.id, title: typeof input.title === "string" ? input.title : "New session", projectID: workspace?.projectID ?? "global", location: { directory }, time: { created: Date.now(), updated: Date.now() },
        ...(typeof input.agent === "string" ? { agent: input.agent } : {}), ...(input.model === undefined ? {} : { model: input.model }) }
      createdSessions.set(created.id, created)
      if (existing === undefined) setTimeout(() => handlers?.onSessions?.(), 0)
      if (accountParams.get("creation") === "unknown") return { status: "unknown", error: { code: "outcome_unknown", message: "Connection closed before creation settled" } }
      const result: RemoteRequestOutcome = { status: "ok", value: { data: created } }
      const delay = Number(accountParams.get("creationDelay") ?? 0)
      return delay > 0 ? new Promise((resolve) => setTimeout(() => resolve(result), delay)) : result
    }
    if (operation === "session.get") {
      if (emptyBackend && !createdSessions.has(targetSessionID))
        return { status: "failed", error: { code: "session_not_allowed", message: "Session not found" } }
      const info = createdSessions.get(targetSessionID) ?? sessions.find((item) => item.id === targetSessionID) ?? (accountParams.has("descendants") && ["ses_grandchild", "ses_grand_sibling", "ses_deep"].includes(targetSessionID) ? { id: targetSessionID, title: `Child: ${targetSessionID}`, parentID: targetSessionID === "ses_deep" ? "ses_grandchild" : "ses_child", agent: "builder", time: { created: ago(10), updated: ago(1) } } : undefined)
      return info ? { status: "ok", value: { data: info } } : { status: "failed", error: { code: "session_not_allowed", message: "Session not found" } }
    }
    if (operation === "session.list") {
      inventoryInputs.push(input ?? {})
      if (inventoryCount > 0) {
        if (input?.status === "waiting") {
          const attention = statusAttention ?? new Set(unreplied(permissions).length + unreplied(guardrails).length > 0 ? [sessionID] : [])
          const data = [...attention].filter((id) => !statusFailed.has(id) && !statusLost.has(id)).flatMap((id) => {
            const stored = sessions.find((session) => session.id === id)
            if (stored !== undefined) return [stored]
            const number = Number(id.match(/^ses_inventory_(\d+)$/)?.[1])
            if (!Number.isInteger(number) || number < 0 || number >= inventoryCount) return []
            return [{ id, title: `Inventory Session ${number}`, projectID: number % 2 === 1 ? "prj_other" : "prj_remote",
              location: { directory: number % 2 === 1 ? "/workspace/other" : "/workspace/ycoding" }, time: { created: number, updated: inventoryCount - number } }]
          }).filter((session) => input.workspace === undefined || groupOf(session).id === input.workspace)
          return { status: "ok", value: { data: { data: data.slice(0, Number(input.limit ?? 50)), cursor: {} } } }
        }
        const limit = inventoryPageRows > 0 ? inventoryPageRows : Math.min(50, Number(input?.limit ?? 50))
        const odd = input?.workspace === "workspace_other"
        const anchor = typeof input?.around === "string" ? Number(input.around.match(/^ses_inventory_(\d+)$/)?.[1]) : NaN
        const offset = Number.isInteger(anchor) ? Math.max(0, (input?.workspace === undefined ? anchor : Math.floor(anchor / 2)) - Number(input?.before ?? 0)) : Number(input?.cursor ?? 0)
        const sought = typeof input?.search === "string" ? Number(input.search.match(/\d+$/)?.[0]) : NaN
        const ids = input?.status === "running" ? [14_000] : typeof input?.search === "string"
          ? Number.isInteger(sought) && sought >= 0 && sought < inventoryCount && (input.status !== "idle" || sought !== 14_000) ? [sought] : []
          : undefined
        const count = ids === undefined ? input?.workspace === undefined ? inventoryCount : odd ? Math.floor(inventoryCount / 2) : Math.ceil(inventoryCount / 2)
          : ids.filter((id) => id % 2 === Number(odd)).length
        const data = Array.from({ length: Math.min(limit, Math.max(0, count - offset)) }, (_, index) => {
          const number = ids === undefined ? input?.workspace === undefined ? offset + index : (offset + index) * 2 + Number(odd) : ids[offset + index]!
          const other = number % 2 === 1
          return { id: `ses_inventory_${number}`, title: `Inventory Session ${number}`, projectID: other ? "prj_other" : "prj_remote",
            location: { directory: other ? "/workspace/other" : "/workspace/ycoding" }, time: { created: number, updated: inventoryCount - number } }
        })
        const result = { status: "ok" as const, value: { data: { data, cursor: { ...(offset > 0 ? { previous: String(Math.max(0, offset - limit)) } : {}),
          ...(offset + data.length < count ? { next: String(offset + data.length) } : {}) } } } }
        if (input?.workspace !== undefined && accountParams.get("sessionListGate") === "1" && sessionListsHeld)
          return new Promise<RemoteRequestOutcome>((resolve) => heldSessionLists.push(() => resolve(result)))
        return input?.workspace !== undefined && sessionListDelayMs > 0
          ? new Promise<RemoteRequestOutcome>((resolve) => setTimeout(() => resolve(result), sessionListDelayMs)) : result
      }
      const data = [...createdSessions.values(), ...(emptyBackend ? [] : sessions)]
        .filter((session) => input?.workspace === undefined || groupOf(session).id === input.workspace)
        .filter((session) => !paletteAcceptance || typeof input?.search !== "string" || `${session.title} ${session.id}`.toLowerCase().includes(input.search.toLowerCase()))
        .filter((session) => input?.parentID !== null || Reflect.get(session, "parentID") === undefined)
        .filter((session) => {
          const waiting = (statusAttention?.has(session.id) ?? (session.id === sessionID && unreplied(permissions).length + unreplied(guardrails).length > 0)) && !statusFailed.has(session.id) && !statusLost.has(session.id)
          return input?.status === "waiting" ? waiting : input?.status === "running" ? statusRunning.has(session.id) && !waiting
            : input?.status === "idle" ? !waiting && !statusRunning.has(session.id) && Reflect.get(session.time, "archived") === undefined : true
        })
        .sort((left, right) => {
          if (input?.order === "desc") return right.time.updated - left.time.updated
          if (input?.order !== "active") return 0
          const group = (id: string) => (statusAttention?.has(id) ?? (id === sessionID && unreplied(permissions).length + unreplied(guardrails).length > 0)) && !statusFailed.has(id) && !statusLost.has(id) ? 0 : statusRunning.has(id) ? 1 : 2
          return group(left.id) - group(right.id) || (Reflect.get(right.time, "active") ?? right.time.updated) - (Reflect.get(left.time, "active") ?? left.time.updated) || (left.id < right.id ? -1 : left.id > right.id ? 1 : 0)
        })
        .slice(0, typeof input?.limit === "number" ? input.limit : undefined)
      return { status: "ok", value: { data: { data, cursor: {} } } }
    }
    if (operation === "session.active") return { status: "ok", value: { data: { [sessionID]: { type: "running" } } } }
    if (operation === "session.subagent.list") {
      if (accountParams.has("descendants") && targetSessionID !== sessionID) {
        descendantListReads.push({ sessionID: targetSessionID, input })
        const children = targetSessionID === "ses_child"
          ? [{ sessionID: "ses_grandchild", description: "Verify descendant", state: "waiting" }, { sessionID: "ses_grand_sibling", description: "Review sibling work", state: "completed" }]
          : targetSessionID === "ses_grandchild" ? [{ sessionID: "ses_deep", description: "Inspect deeper work", state: "running" }] : []
        const data = children.map(child => ({ ...child, parentID: targetSessionID, agent: "builder", model, background: true, revision: 1, time: { created: ago(10), updated: ago(1) }, ...(child.state === "waiting" ? { question: { id: "qst_grandchild", text: "May I proceed?" } } : {}) }))
        const running = data.filter((task) => task.state === "running").length
        const waiting = data.filter((task) => task.state === "waiting").length
        return { status: "ok", value: { data: { data, summary: { total: data.length, active: running + waiting, running, waiting }, cursor: {} } } }
      }
      if (accountParams.get("team") === "unsupported") return { status: "failed", error: { code: "unknown_operation", message: "Unknown operation" } }
      if (targetSessionID === sessionID && (parity === "partial" || parity === "project")) {
        const partial = parity === "partial"
        const names = partial ? [["ses_child", "Inspect ledger"]] : [["ses_child_build", "Verify the bundle"], ["ses_child_docs", "Update paging notes"]]
        const data = names.map(([id, description]) => ({ sessionID: id, description, parentID: sessionID, state: "running", model, agent: "explore", background: false, revision: 1, time: { created: ago(5), updated: ago(1) } }))
        const active = partial ? 7 : 2
        return { status: "ok", value: { data: { data, summary: { total: partial ? 14 : 2, active, running: active, waiting: 0 }, cursor: partial ? { next: "more" } : {} } } }
      }
      if (remoteScenarioData?.tasks !== undefined) {
        const data = targetSessionID === sessionID ? remoteScenarioData.tasks.map((task) => ({ ...task, model, background: true, revision: 1, time: { created: ago(5), updated: ago(1), ...(task.state === "completed" ? { completed: ago(2) } : {}) } })) : []
        const running = data.filter((task) => task.state === "running").length
        return { status: "ok", value: { data: { data, summary: { total: data.length, active: running, running, waiting: 0 }, cursor: {} } } }
      }
      const tasks = targetSessionID === sessionID && !noTeam ? [{
        sessionID: "ses_child", parentID: sessionID, description: "Fix flaky suite", agent: "general", model, background: true,
        ...(teamSize === 5 ? { pinnedAt: ago(10) } : {}),
        state: childQuestion && !childQuestionAnswered && teamSize < 4 ? "waiting" : teamReported ? "completed" : teamCancelState, revision: teamReported ? 2 : teamCancelState === "running" ? 1 : 2,
        ...(childQuestion && !childQuestionAnswered && teamSize < 4 ? { question: { id: "qst_fixture", text: "May I update the scoped tests?", time: ago(1) } } : {}),
        time: { created: ago(30), updated: ago(teamReported ? 0 : 4) },
      }, ...(teamSize >= 2 ? [{ sessionID: "ses_second", parentID: sessionID, description: "Inspect source", agent: "researcher", model, background: true,
        state: secondReported ? "completed" : teamSize >= 4 ? "supervising" : "running", revision: secondReported ? 2 : 1, time: { created: ago(20), updated: ago(2) } }] : []),
      ...(teamSize >= 4 ? [{ sessionID: "ses_third", parentID: sessionID, description: "Mock socket drops", agent: "tester", model, background: true,
        state: childQuestion && !childQuestionAnswered ? "waiting" : "running", revision: childQuestionAnswered ? 3 : 1,
        ...(childQuestion && !childQuestionAnswered ? { question: { id: "qst_fixture", text: "May I update the scoped tests?", time: ago(1) } } : {}),
        time: { created: ago(18), updated: ago(1) } }, { sessionID: "ses_fourth", parentID: sessionID, description: "Verify jitter", agent: "tester", model, background: true,
        state: "failed", revision: 2, time: { created: ago(16), updated: ago(1), completed: ago(1) } }] : []),
      ...(teamSize === 5 ? [{ sessionID: "ses_fifth", parentID: sessionID, description: "Sync documentation", agent: "writer", model, background: true,
        state: "completed", revision: 2, time: { created: ago(14), updated: ago(2), completed: ago(2) } }] : [])] : []
      const officeTasks = accountParams.get("team") === "office-large-family" ? Array.from({ length: 5 }, (_, index) => ({
        sessionID: `ses_office_child_${index + 2}`, parentID: sessionID, description: `Inspect Office area ${index + 2}`, agent: "researcher", model, background: true,
        state: "running", revision: 1, time: { created: ago(25 - index), updated: ago(3) },
      })) : []
      tasks.push(...officeTasks)
      const running = tasks.filter((task) => task.state === "running" || task.state === "supervising").length
      const waiting = tasks.filter((task) => task.state === "waiting").length
      const active = running + waiting + tasks.filter((task) => task.state === "cancelling").length
      return { status: "ok", value: { data: { data: tasks, summary: { total: tasks.length, active, running, waiting }, cursor: {} } } }
    }
    if (operation === "session.taskCosts") {
      const variant = accountParams.get("taskCosts") ?? "known"
      if (variant === "unsupported") return { status: "failed", error: { code: "unknown_operation", message: "Update YCoding on this machine" } }
      const tasks = Array.isArray(input?.sessionIDs) ? input.sessionIDs.flatMap((id) => typeof id === "string" ? [fixtureTaskCost(id, variant)] : []) : []
      return { status: "ok", value: { data: { tasks, total: accountedTask("ses_fixture", 0.25, 20).total, history: "retained" } } }
    }
    if (operation === "session.team.economics") return { status: "ok", value: { data: Array.isArray(input?.sessionIDs) ? input.sessionIDs.map((id) => ({ sessionID: id, cost: 0.25, tokens: { input: 10, output: 5, reasoning: 2, cache: { read: 3, write: 0 } }, cacheHitRatio: 0.75, contextTotal: 800, contextLimit: 2_000, cacheRead: 3, cacheWrite: 0 })) : [] } }
    if (operation === "session.subagent.answer" && childQuestion) {
      const childID = teamSize >= 4 ? "ses_third" : "ses_child"
      if (targetSessionID !== sessionID || input?.childID !== childID || input.questionID !== "qst_fixture" || childQuestionAnswered)
        return { status: "failed", error: { code: "forbidden", message: "Question is not pending in this family" } }
      const answered = (): RemoteRequestOutcome => {
        childQuestionAnswered = true
        return { status: "ok", value: { data: { sessionID: childID, parentID: sessionID, description: teamSize >= 4 ? "Mock socket drops" : "Fix flaky suite", agent: teamSize >= 4 ? "tester" : "general", model, background: true, state: "running", revision: 3, time: { created: ago(teamSize >= 4 ? 18 : 30), updated: ago(0) } } } }
      }
      return accountParams.get("childAnswerGate") === "1" ? new Promise<void>((resolve) => { releaseChildAnswer = resolve }).then(answered) : answered()
    }
    if (operation === "session.subagent.cancel") {
      if (targetSessionID !== sessionID || input?.childID !== "ses_child") return { status: "failed", error: { code: "forbidden", message: "Not a managed child" } }
      teamCancelState = "cancelling"
      return { status: "ok", value: { data: { sessionID: "ses_child", parentID: sessionID, description: "Fix flaky suite", agent: "general", model, background: true, state: "cancelling", revision: 2, time: { created: ago(30), updated: ago(1) } } } }
    }
    if (operation === "session.team.shell.list" && (parity === "project" || parity === "partial")) return { status: "ok", value: { truncated: parity === "partial", data: [
      { id: "sh_one", ownerID: sessionID, command: "bun test test/session-page.test.ts", status: "running", startedAt: parityShellOneStartedAt },
      { id: "sh_two", ownerID: sessionID, command: "finished-check", status: "exited", startedAt: parityShellTwoStartedAt, completedAt: parityShellTwoCompletedAt },
    ] } }
    if (operation === "session.team.shell.list") return { status: "ok", value: { data: teamShellKilled || noTeam || remoteScenarioData?.name === "reading-room" || remoteScenarioData?.name === "connected-evidence" ? [] : [{ id: "sh_team", ownerID: "ses_child", command: "bun test", status: "running", startedAt: teamShellStartedAt }] } }
    if (operation === "session.team.shell.control") {
      if (targetSessionID !== sessionID || input?.shellID !== "sh_team" || input.action !== "stop") return { status: "failed", error: { code: "forbidden", message: "Shell is outside this family" } }
      return { status: "ok", value: {} }
    }
    if (operation === "session.side-chat.list") return { status: "ok", value: { data: [{ id: "ses_btw", title: "Side question", updatedAt: ago(2) },
      ...(createdSideChatID ? [{ id: createdSideChatID, title: "New side chat", updatedAt: Date.now() }] : [])], cursor: {} } }
    if (operation === "session.side-chat.create") {
      if (targetSessionID !== sessionID || typeof input?.id !== "string") return { status: "failed", error: { code: "forbidden", message: "Side chat root is unavailable" } }
      createdSideChatID = input.id
      const created = { id: input.id, parentID: sessionID, agent: "btw", title: "New side chat", projectID: "prj_remote", location: { directory: "/workspace/ycoding" }, time: { created: Date.now(), updated: Date.now() } }
      createdSessions.set(created.id, created)
      handlers?.onSessions?.()
      return { status: "ok", value: { data: created } }
    }
    if (operation === "session.family.activity" && accountParams.get("familyActivity") === "unsupported") return { status: "failed", error: { code: "unknown_operation", message: "Update YCoding" } }
    if (operation === "session.family.activity" && Array.isArray(input?.sessionIDs) && input.sessionIDs.length === 0 && targetSessionID === sessionID) {
      const root = foregroundID ? { sessionID, executing: true, executionID: foregroundID } : { sessionID, executing: false }
      return { status: "ok", value: { data: [root] } }
    }
    if (operation === "session.family.activity" && noTeam) return { status: "ok", value: { data: [{ sessionID, executing: statusRunning.has(sessionID) }] } }
    if (operation === "session.family.activity" && (remoteScenarioData?.name === "reading-room" || remoteScenarioData?.name === "connected-evidence")) return { status: "ok", value: { data: [{ sessionID, executing: false }] } }
    if (operation === "session.family.activity") return { status: "ok", value: { data: [
      { sessionID, executing: accountParams.get("team") !== "two" && !accountParams.has("gathering"), ...(accountParams.get("team") === "two" || accountParams.has("gathering") ? {} : { activity: { kind: "tool", room: "developer", text: "Editing store.ts" } }) },
      ...(Array.isArray(input?.sessionIDs) ? input.sessionIDs.filter((id): id is string => typeof id === "string") : []).map((id) => ({ sessionID: id, executing: !accountParams.has("gathering"), activity: id === "ses_second"
        ? { kind: "tool", room: "research", text: "Reading projection.ts" }
        : { kind: "tool", room: "qa", text: "Running bun test" } })),
    ] } }
    if (operation === "mcp.app.view" && accountParams.has("mcpApp")) {
      if (targetSessionID !== sessionID || input?.messageID !== "msg_mcp_app" || input.callID !== "call_report") return { status: "ok", value: {} }
      return { status: "ok", value: { data: { resourceUri: "ui://fixture/report", html: "<h1>Scoped report preview</h1>", tool: "fixture_report", input: {}, output: { content: [{ type: "text", text: "Canonical report result" }] } } } }
    }
    if (operation === "session.snapshot") {
      if (historyProbe && targetSessionID === sessionID) {
        const page = (first: number, count: number, found?: string): RemoteRequestOutcome => ({ status: "ok", value: { data: {
          sourceEpoch, session: sessions.find(item => item.id === sessionID), watermark: { type: "log.synced", aggregateID: sessionID, seq: snapshotWatermark },
          messages: Array.from({ length: count }, (_, index) => {
            const n = first + index
            return { id: `msg_history_${n}`, type: "user", text: n === 82 ? "heavy 40" : `Prompt ${n}`, files: [], agents: [], time: { created: n, consumed: n + 1 } }
          }),
          ...(first > 1 ? { before: `msg_history_${first}` } : {}), ...(first + count < 765 && count > 0 ? { after: `msg_history_${first + count - 1}` } : {}),
          ...(found === undefined ? {} : { found }),
        } } })
        if (input?.limit !== 100 || input.around !== undefined) throw new Error("Unexpected history request")
        if (input.search === "heavy 40" && input.before === undefined) return page(32, 100, "msg_history_82")
        if (input.search === "heavy 40" && input.before === "msg_history_82") return page(1, 0)
        if (input.search === "unavailable") return { status: "failed", error: { code: "internal_error", message: "History temporarily unavailable" } }
        if (input.search !== undefined) throw new Error("Unexpected history search")
        if (input.oldest === true) return page(1, 100)
        if (input.before === "msg_history_665") return olderPage.promise.then(() => page(565, 100))
        if (input.before !== undefined || input.after !== undefined) throw new Error("Unexpected history cursor")
        return page(665, 100)
      }
      const childTranscript = accountParams.get("childTranscript")
      if (targetSessionID !== sessionID && ["ready", "unavailable", "failed", "mismatched"].includes(childTranscript ?? "")) {
        childSnapshotReads.push({ sessionID: targetSessionID, input })
        const firstRead = targetSessionID === "ses_child" && childSnapshotReads.filter(read => read.sessionID === targetSessionID).length === 1
        if (firstRead && childTranscript === "unavailable") return { status: "unavailable", reason: "request-limit" }
        if (firstRead && childTranscript === "failed") return { status: "failed", error: { code: "unknown_operation", message: "Child snapshots are unavailable on this connector." } }
        const returnedID = firstRead && childTranscript === "mismatched" ? "ses_wrong_child" : targetSessionID
        return { status: "ok", value: { data: {
          sourceEpoch,
          session: { ...sessions.find(item => item.id === targetSessionID), ...(accountParams.has("descendants") && ["ses_grandchild", "ses_grand_sibling", "ses_deep"].includes(targetSessionID) ? { title: `Child: ${targetSessionID}`, parentID: targetSessionID === "ses_deep" ? "ses_grandchild" : "ses_child", agent: "builder", time: { created: ago(10), updated: ago(1) } } : {}), id: returnedID },
          messages: [
            { id: `${returnedID}_prompt`, type: "user", text: `Prompt from ${returnedID}.`, time: { created: ago(3), consumed: ago(3) } },
            { id: `${returnedID}_reply`, type: "assistant", agent: "general", model, content: [
              { type: "text", text: `Transcript from ${returnedID}.` },
              { type: "tool", id: `${returnedID}_read`, name: "read", executed: true, state: { status: "completed", input: { path: "synthetic-child.txt" }, content: [{ type: "text", text: `Tool output from ${returnedID}.` }] }, time: { created: ago(2), ran: ago(2), completed: ago(2) } },
            ], time: { created: ago(2), completed: ago(1) } },
          ],
          watermark: { type: "log.synced", aggregateID: targetSessionID, seq: 0 },
        } } }
      }
      return {
        status: "ok",
        value: { data: {
          sourceEpoch,
          session: createdSessions.get(targetSessionID) ?? sessions.find((item) => item.id === targetSessionID),
          messages: targetSessionID === "ses_lead" ? [
            { id: "project_user", type: "user", text: "Prepare the release, update the checkout API and draft rollout notes.", time: { created: ago(30), consumed: ago(30) } },
            { id: "project_reply", type: "assistant", agent: "build", content: [{ type: "text", text: "I’ll split the work between the members and report their progress here." }], time: { created: ago(29), completed: ago(29) } },
            ...(projectCards ? [
              { title: "Coordinate-the-release-train-checkout-api-migration-and-rollout-notes-for-every-region", event: "completed", excerpt: "## Summary\n- Updated `packages/core/src/session/coordination-runtime.ts` and `apps/web/src/remote/ui/conversation.tsx`\n- Verified **commit** 9f3c2a7d41b8e6f05c9d2e1a7b3f8c4d6e0a1b2c3d4e5f60718293a4b5c6d7e8\n```\nbun test ./test/coordination-runtime.test.ts\n```\nAll cases passed; see /workspace/release/checkout-api/very/long/path/to/the/generated/report.json for detail." },
              { title: "Build worker", event: "failed", excerpt: "Build failed." },
              { title: "Lint worker", event: "interrupted" },
              { title: "Schema reviewer", event: "question", requestID: "q_cards", excerpt: "Which column should checkout read: `orders.total_cents` or `orders.amount`?" },
              { title: "Update checkout API", event: "escalated", requestID: "per_cards", excerpt: "Needs production credentials.", escalatedBy: { sessionID: "ses_migration", title: "Migration agent" } },
            ].map((card, index) => ({ id: `project_card_${index}`, type: "synthetic", text: "Project notification", description: "Project notification", metadata: { source: "project_notification", groupID: "cgrp_release", memberSessionID: `ses_card_${index}`, ...card }, time: { created: ago(18 - index) } })) : [
              { id: "project_done", type: "synthetic", text: "Project notification", description: "Project notification", metadata: { source: "project_notification", groupID: "cgrp_release", memberSessionID: "ses_docs", title: "Docs worker", event: "completed", excerpt: "Rollout notes drafted." }, time: { created: ago(18) } },
              { id: "project_ask", type: "synthetic", text: "Project notification", description: "Project notification", metadata: { source: "project_notification", groupID: "cgrp_release", memberSessionID: "ses_tests", title: "Test runner", event: "question", requestID: "q_member", excerpt: "Which column should checkout read?" }, time: { created: ago(4) } },
            ]),
            ...(projectChain === undefined ? [] : [{ id: "project_escalated", type: "synthetic", text: "Project notification", description: "Project notification", metadata: { source: "project_notification", groupID: "cgrp_release", memberSessionID: "ses_api", title: "Update checkout API", event: "escalated", requestID: "per_api", kind: "permission", excerpt: "Needs production credentials.", escalatedBy: { sessionID: "ses_driver", title: "Migration agent" } }, time: { created: ago(2) } }]),
          ] : targetSessionID === sessionID ? structuredClone(messages) : targetSessionID === "ses_child" && accountParams.has("childTranscript") ? structuredClone(accountParams.get("childTranscript") === "images" ? messages : defaultMessages) : [],
          watermark: { type: "log.synced", aggregateID: targetSessionID, seq: targetSessionID === sessionID ? snapshotWatermark : 0 },
        } },
      }
    }
    if (operation === "session.usageReport") return accountParams.get("sessionCost") === "none" ? { status: "failed", error: { code: "unknown_operation", message: "Unknown operation" } } : { status: "ok", value: { data: {
      group: "model", rows: [], rowCount: 1, scope: "session",
      total: { logical: 3, physical: 3, helpers: 0, continued: 0, fallback: 0, tokens: { input: 1200, output: 400, reasoning: 0, cache: { read: 0, write: 0 } },
        cost: 0.14, costProvenance: "recorded", costCoverage: { pricedRequests: 3, unpricedRequests: 0 } } } } }
    if (operation === "autonomyDefaults.get" && accountParams.has("workspaceDefaults") && input?.includeExecution === true) return { status: "ok", value: { data: { permissions: "approve_for_me", guardrails: "approve_for_me", answers: "approve_for_me", execution: "sandboxed" } } }
    if (operation === "session.autonomy.get") {
      if (createdSessions.has(targetSessionID)) return autonomyResponse({ mode: "normal" }, { permissions: "manual", guardrails: "manual", answers: "manual" })
      return autonomyResponse(remoteScenarioData?.autonomy ?? {
            mode: "normal",
            ...(accountParams.get("goal") === "none" ? {} : { goal: { text: ledger ? "Ship the Ledger workspace" : "Ship the remote workspace", status: "active", iteration: 3, noProgress: 0, maxNoProgress: 5 } }),
            ...autonomyExtras(),
          })
    }
    if (operation === "session.permission.list") return { status: "ok", value: { data: targetSessionID === sessionID && (acceptedPreview || accountParams.get("team") !== "two") ? unreplied(permissions).map(withChain) : [] } }
    if (operation === "session.guardrail.request.list") return { status: "ok", value: { data: targetSessionID === sessionID && accountParams.get("team") !== "two" ? unreplied(guardrails).map((item) => withChain(accountParams.get("grades") === "1" ? { ...item, escalation: { choice: "escalate", confidence: 0.61, grades: fixtureGrades } } : item)) : [] } }
    if (operation === "session.guardrail.status") return { status: "ok", value: { data: {
      rootSessionID: sessionID, customRules: 0, approvals: 0, blocked: 0, counters: [], invalidFiles: [],
      decisions: accountParams.has("decisionHistory") ? [
        { sessionID, requestID: "grq_test", created: ago(30), reply: "once", decidedBy: "manual", source: { messageID: "msg_assistant", callID: "call_shell" } },
        { sessionID, requestID: "grq_other", created: ago(29), reply: "always", decidedBy: "decision-model", ruleIDs: ["standard.fixture"], source: { type: "external", invocationID: "ext_123" } },
      ] : accountParams.get("grades") === "1" ? [
        { sessionID, requestID: "grq_graded", created: ago(30), reply: "reject", choice: "approve_all", confidence: 0.934567, grades: fixtureGrades },
        { sessionID, requestID: "grq_legacy", created: ago(29), reply: "reject", choice: "reject", confidence: 0.71 },
      ] : [],
    } } }
    if (ledger && requestMode !== "form" && operation === "session.form.list") return { status: "ok", value: [] }
    if (operation === "session.form.list" && readingDecision && targetSessionID === sessionID) return { status: "ok", value: [readingForm] }
    if (operation === "session.form.list" && (questionHidden.value || gatesCleared)) return { status: "ok", value: [] }
    if (operation === "session.form.list") return {
      status: "ok",
      value: targetSessionID !== sessionID || accountParams.get("team") === "two" ? [] : remoteScenarioData === undefined
        ? (formMode === "constraints" ? unreplied([constraintsForm]) : unreplied(formMode === "all" ? [form, allForm] : [form])).map(value => withChain(value)).map(value => value.id === form.id && questionAssessment ? { ...value, assessment: questionAssessment } : value)
        : unreplied(remoteScenarioData.forms).map(withChain),
    }
    if (
      operation === "session.permission.reply" ||
      operation === "session.guardrail.request.reply" ||
      operation === "session.form.reply" ||
      operation === "session.form.cancel"
    ) {
      if (operation === "session.permission.reply" && accountParams.get("permissionConflict") === "hold") return new Promise<RemoteRequestOutcome>((resolve) => {
        Object.assign(window, { releasePermissionConflict: () => resolve({ status: "failed", error: { code: "internal_error", message: "already settled from another browser" } }) })
      })
      const requestID = typeof input?.requestID === "string" ? input.requestID : undefined
      const formID = typeof input?.formID === "string" ? input.formID : undefined
      if (requestID !== undefined) answered.add(requestID)
      if (formID !== undefined) {
        formRequests.push({ operation, input })
      }
      if (formID !== undefined && formOutcome === "unknown") return { status: "unknown", error: { code: "outcome_unknown", message: "Synthetic unknown Form outcome" } }
      if (formID !== undefined) answered.add(formID)
      if (questionFlow && operation === "session.form.reply" && formID === form.id && typeof input?.answer === "object" && input.answer !== null && "q0" in input.answer && typeof input.answer.q0 === "string") {
        const structured = { answers: [[input.answer.q0]], ...(questionAssessment === undefined ? {} : { assessment: questionAssessment }) }
        emitEvent(sessionID, { type: "session.tool.success", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { sessionID, assistantMessageID: "msg_question_flow", callID: "call_question_flow", structured, content: [] } })
        messages = messages.map((message) => typeof message === "object" && message !== null && Reflect.get(message, "id") === "msg_question_flow" ? { ...message, content: [{ type: "tool", id: "call_question_flow", name: "question", state: { status: "completed", input: { questions: [{ header: "Scope", question: form.fields[0]!.description, options: [] }] }, structured, content: [] } }] } : message)
        snapshotWatermark = nextSeq - 1
      }
      if (formID !== undefined && formDelayMs > 0) return new Promise((resolve) => setTimeout(() => resolve({ status: "ok", value: null }), formDelayMs))
      return { status: "ok", value: null }
    }
    if (operation === "session.prompt" && targetSessionID === "ses_child") return { status: "failed", error: { code: "subagent_read_only", message: "Managed subagents accept input only from their parent Session" } }
    const scripted = operation === "session.prompt" && promptOutcome !== "unknown" ? scriptedReplies.shift() : undefined
    const deliverScripted = () => { if (scripted !== undefined) setTimeout(() => { void deliverReply(String(input?.id), String(input?.text), scripted) }, 0) }
    if (operation === "session.prompt" && promptOutcome === "hold") {
      return new Promise((resolve) => {
        heldPrompts.push((result) => { if (result === "ok") deliverScripted(); resolve(result === "ok" ? { status: "ok", value: { data: { id: input?.id, sessionID: targetSessionID, type: "user", delivery: input?.delivery ?? "steer", admittedSeq: 43, timeCreated: Date.now() } } } : result === "failed"
          ? { status: "failed", error: { code: "invalid_message", message: "Synthetic failed prompt" } }
          : { status: "unknown", error: { code: "outcome_unknown", message: "Synthetic unknown prompt outcome" } })})
      })
    }
    if (operation === "session.prompt") deliverScripted()
    if (operation === "session.prompt") return promptOutcome === "unknown"
      ? { status: "unknown", error: { code: "outcome_unknown", message: "Synthetic unknown prompt outcome" } }
      : { status: "ok", value: { data: { id: input?.id, sessionID: targetSessionID, type: "user", delivery: input?.delivery ?? "steer", admittedSeq: 43, timeCreated: Date.now() } } }
    if (operation === "shell.output") return shellOutputPage(input)
    if (operation === "session.autonomy.set") {
      currentModes = { permissions: readMode(input?.permissions, currentModes.permissions), guardrails: readMode(input?.guardrails, currentModes.guardrails), answers: readMode(input?.answers, currentModes.answers) }
      if (input?.defer === true) defer = {}
      if (input?.defer === false) defer = undefined
      if (typeof input?.goal === "string") {
        const active: RemoteRequestOutcome = autonomyResponse({ mode: "normal", ...autonomyExtras(),
          goal: { text: input.goal, status: "active", iteration: 0, noProgress: 0, maxNoProgress: 3 } })
        if (!goalGate) return active
        return new Promise((resolve) => {
          releaseGoal = (result) => resolve(result === "ok" ? active : result === "failed"
            ? { status: "failed", error: { code: "internal_error", message: "Goal calculation failed" } }
            : { status: "unknown", error: { code: "outcome_unknown", message: "Request timed out" } })
        })
      }
      return autonomyResponse({ mode: "normal", ...autonomyExtras() })
    }
    if (operation === "session.review.list") {
      if (failNextReview) { failNextReview = false; return { status: "failed", error: { code: "internal_error", message: "Review list unavailable" } } }
      if (accountParams.get("reviewList") === "error" && operationCounts.get(operation) === 1) return { status: "failed", error: { code: "internal_error", message: "Review list unavailable" } }
      return { status: "ok", value: { data: structuredClone(reviewItems.filter((item) => item.rootSessionID === targetSessionID || item.sessionID === targetSessionID)) } }
    }
    if (operation === "session.review.decide") {
      if (accountParams.get("reviewDecide") === "unknown") return { status: "unknown", error: { code: "outcome_unknown", message: "Synthetic unknown review outcome" } }
      const mode = accountParams.get("reviewDecide")
      if (mode === "failed" || (mode === "fail-twice" && (operationCounts.get(operation) ?? 0) <= 2))
        return { status: "failed", error: { code: "invalid_message", message: "Decision was not accepted" } }
      reviewItems = reviewItems.filter((item) => item.itemID !== input?.itemID)
      return { status: "ok", value: null }
    }
    if (operation === "keepAwake.get" || operation === "keepAwake.set") {
      if (operation === "keepAwake.set" && typeof input?.enabled === "boolean") keepAwakeManual = input.enabled
      if (keepAwakeOverride) return { status: "ok", value: { data: keepAwakeOverride } }
      if (accountParams.get("keepAwake") === "error" || accountParams.get("keepAwake") === "unsupported") return { status: "ok", value: { data: { state: accountParams.get("keepAwake"), message: "Machine keep-awake is unavailable" } } }
      const held = defer !== undefined && accountParams.get("deferHold") !== "failed"
      return { status: "ok", value: { data: { state: keepAwakeManual || held ? "on" : "off", lid: keepAwakeManual || held ? accountParams.get("lid") ?? "on" : "off", deferHold: held, manual: keepAwakeManual } } }
    }
    if (operation === "session.message.delete") {
      const messageID = input?.messageID
      const message = messages.find((item) => item && typeof item === "object" && Reflect.get(item, "id") === messageID)
      if (!message || typeof message !== "object") return { status: "failed", error: { code: "not_found", message: "This message is no longer available." } }
      const time: unknown = Reflect.get(message, "time")
      if (time && typeof time === "object" && typeof Reflect.get(time, "consumed") === "number") return { status: "failed", error: { code: "message_read", message: "YCoding has already read this message." } }
      messages = messages.filter((item) => item !== message)
      emitEvent(sessionID, { type: "session.input.deleted", data: { sessionID, inputID: messageID } })
      return { status: "ok", value: null }
    }
    if (operation === "session.pending.edit" || operation === "session.pending.remove" || operation === "session.pending.steer") {
      pendingOperations.push({ operation, sessionID: targetSessionID, input })
      const row = pendingInputs.find((entry) => typeof entry === "object" && entry !== null && Reflect.get(entry, "id") === input?.messageID)
      if (row === undefined || staleInputs.has(String(input?.messageID))) {
        pendingInputs = pendingInputs.filter((entry) => entry !== row)
        return { status: "failed", error: { code: "not_found", message: "That input is no longer pending" } }
      }
      if (operation === "session.pending.edit") {
        if (!row || typeof row !== "object" || Reflect.get(row, "sessionID") !== targetSessionID || !input || typeof input.expectedRevision !== "number" || Reflect.get(row, "editRevision") !== input.expectedRevision || typeof input.text !== "string")
          return { status: "failed", error: { code: "invalid_message", message: "That pending message changed." } }
        const editRevision = input.expectedRevision + 1
        pendingInputs = pendingInputs.map(entry => entry === row ? { ...row, editRevision, data: { ...Object(Reflect.get(row, "data")), text: input.text } } : entry)
        if (lostPendingReceipts.delete(String(input.messageID))) return { status: "unknown", error: { code: "outcome_unknown", message: "Pending edit receipt lost." } }
        return { status: "ok", value: { data: { editRevision } } }
      }
      pendingInputs = operation === "session.pending.remove" ? pendingInputs.filter((entry) => entry !== row) : pendingInputs.map((entry) => entry === row ? { ...Object(entry), delivery: "steer" } : entry)
      return { status: "ok", value: null }
    }
    if (operation === "session.pending.list" && (pendingInputs.length > 0 || pendingOperations.length > 0 || promptOutcome === "unknown" && targetSessionID === sessionID)) return { status: "ok", value: { data: pendingInputs } }
    if (operation === "session.message" && promptOutcome === "unknown" && targetSessionID === sessionID && typeof input?.messageID === "string" && mutationRequests.some(entry => entry.operation === "session.prompt" && entry.input?.id === input.messageID))
      return { status: "failed", error: { code: "not_found", message: "Prompt not found in this Session" } }
    if (operation === "event.subscribe") {
      if (targetSessionID !== undefined) subscribedSessions.add(targetSessionID)
      return { status: "ok", value: { subscription_id: `sub_fixture_${++nextSubscriptionID}` } }
    }
    if (operation === "event.unsubscribe" && targetSessionID !== undefined) subscribedSessions.delete(targetSessionID)
    if (operation === "session.log.read") return { status: "ok", value: { data: { items: [], watermark: snapshotWatermark } } }
    return { status: "ok", value: null }
  }

  const emitEvent = (target: string, event: unknown) => {
    if (target === sessionID && event && typeof event === "object" && "type" in event) {
      if (event.type === "session.execution.started" || event.type === "session.step.started" && !foregroundID) foregroundID = `fixture-${nextSeq}`
      if (event.type === "session.execution.interrupted" || event.type === "session.execution.succeeded" || event.type === "session.execution.failed") foregroundID = undefined
    }
    handlers?.onEvents?.(target, [event])
  }
  Object.assign(window, {
    remoteCancelQuestion: () => {
      answered.add(form.id)
      emitEvent(sessionID, { type: "form.cancelled", data: { id: form.id, sessionID } })
    },
    remoteBoardUpdate: (streamSessionID: string, masterSessionID?: string) => {
      if (!subscribedSessions.has(streamSessionID)) return false
      boardPulse++
      emitEvent(streamSessionID, { type: "coordination.updated", data: { groupID: "cgrp_release", revision: 1, ...(masterSessionID === undefined ? {} : { sessionID: masterSessionID }) } })
      return true
    },
    remoteSetSentMessages: (rows: readonly unknown[]) => { messages = rows; return store.reloadMessages() },
    remoteReadSentMessage: (inputID: string) => {
      messages = messages.map((entry) => {
        if (!entry || typeof entry !== "object" || Reflect.get(entry, "id") !== inputID) return entry
        return { ...entry, time: { ...Object(Reflect.get(entry, "time")), consumed: Date.now() } }
      })
      emitEvent(sessionID, { type: "session.input.consumed", data: { sessionID, inputIDs: [inputID] } })
    },
  })
  Object.assign(window, { remotePendingOperations: pendingOperations, remoteLosePendingReceipt: (id: string) => lostPendingReceipts.add(id), remoteStaleInput: (id: string) => staleInputs.add(id), remoteEmit: (event: unknown) => emitEvent(sessionID, event), remoteCaptureStep: (assistantMessageID: string) => emitEvent(sessionID, { type: "session.step.ended", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { sessionID, assistantMessageID, finish: "stop", cost: 0, tokens: { input: 100, output: 10, reasoning: 0, cache: { read: 0, write: 0 } } } }), remoteSetPendingInputs: (rows: readonly unknown[]) => { pendingInputs = rows; return store.reloadMessages() } })

  const laptopSession = { id: "ses_laptop", title: "Laptop release check", projectID: "prj_laptop", location: { directory: "/workspace/laptop" }, agent: "god", model, time: { created: ago(20), updated: ago(2) } }
  const laptopGroup = { id: "workspace_laptop", projectID: "prj_laptop", directory: "/workspace/laptop", name: "Laptop repository" }
  let laptopNotices: readonly RemoteNotice[] = [{ id: "ntc_7", category: "agent-completed", sessionID: laptopSession.id, createdAt: ago(1) }]
  const machineStatuses: { readonly deviceID: string; readonly kind: RemoteTransportStatus["kind"] }[] = []
  Object.assign(window, { remoteMachineStatuses: machineStatuses })
  const laptopOutcome = (operation: string, input: Readonly<Record<string, unknown>> | undefined, targetSessionID: string | undefined,
    own: RemoteTransportHandlers): RemoteRequestOutcome | Promise<RemoteRequestOutcome> => {
    if (operation === "dots.get" || operation === "dots.set" || operation === "dots.attach" || operation === "dots.detach") return dotsOutcome(operation, input, "dev_laptop")
    if (operation === "notice.subscribe" || operation === "notice.list")
      return { status: "ok", value: noticePageValue({ notices: operation === "notice.list" ? [] : [...laptopNotices], total: laptopNotices.length, unavailable: false }) }
    if (operation === "notice.read" || operation === "notice.readAll") {
      const ids = operation === "notice.readAll" ? laptopNotices.map((notice) => notice.id) : Array.isArray(input?.ids) ? input.ids.filter((id): id is string => typeof id === "string") : []
      laptopNotices = laptopNotices.filter((notice) => !ids.includes(notice.id))
      own.onNotices?.({ type: "notice.removed", ids, total: laptopNotices.length })
      return { status: "ok", value: null }
    }
    if (targetSessionID !== undefined && targetSessionID !== laptopSession.id) return { status: "failed", error: { code: "session_not_allowed", message: "Session not found" } }
    if (operation === "workspace.list") return { status: "ok", value: { data: [laptopGroup] } }
    if (operation === "session.status") return { status: "ok", value: { running: [], attention: [], failed: [], lost: [] } }
    if (operation === "session.list") return { status: "ok", value: { data: { data: input?.status === undefined || input.status === "idle" ? [laptopSession] : [], cursor: {} } } }
    if (operation === "session.get") return { status: "ok", value: { data: laptopSession } }
    if (operation === "session.snapshot") return { status: "ok", value: { data: { sourceEpoch: "epoch_laptop", session: laptopSession, messages: [
      { id: "msg_laptop_user", type: "user", text: "Check the laptop release build.", time: { created: ago(19), consumed: ago(19) } },
      { id: "msg_laptop_assistant", type: "assistant", agent: "god", model, content: [{ type: "text", text: "The laptop release build passed." }], time: { created: ago(18), completed: ago(17) } },
    ], watermark: { type: "log.synced", aggregateID: laptopSession.id, seq: 0 } } } }
    if (operation === "session.subagent.list") return { status: "ok", value: { data: [], summary: { total: 0 }, cursor: {} } }
    if (operation === "session.autonomy.get") return autonomyResponse({ mode: "normal" }, { permissions: "manual", guardrails: "manual", answers: "manual" })
    if (targetSessionID !== undefined && operation.endsWith(".list")) return { status: "ok", value: { data: [], cursor: {} } }
    return outcome(operation, input, targetSessionID)
  }
  const machineTransport = (deviceID: string, own: RemoteTransportHandlers): RemoteTransport => {
    let current: RemoteTransportStatus = { kind: "idle" }
    let opening: ReturnType<typeof setTimeout> | undefined
    const publish = (status: RemoteTransportStatus) => {
      current = status
      machineStatuses.push({ deviceID, kind: status.kind })
      own.onStatus?.(status)
    }
    return {
      connect: () => {
        publish({ kind: "connecting", attempt: 0 })
        opening = setTimeout(() => {
          publish({ kind: "open" })
          own.onSessions?.()
        }, 200)
      },
      close: (code = 1000, reason = "client closed") => {
        clearTimeout(opening)
        publish({ kind: "closed", code, reason, retryable: false })
      },
      setPriority: () => {},
      hasMatchingContract: () => true,
      status: () => current,
      request: async (operation, request) => {
        deviceRequests.push({ deviceID, operation, ...(request?.sessionID === undefined ? {} : { sessionID: request.sessionID }), sent: current.kind === "open" })
        if (current.kind !== "open") return { status: "unavailable", reason: "not-connected" }
        requestLog.push({ at: Math.round(performance.now()), operation, ...(request?.input === undefined ? {} : { input: request.input }) })
        return deviceID === "dev_laptop" ? laptopOutcome(operation, request?.input, request?.sessionID, own) : outcome(operation, request?.input, request?.sessionID, request?.workspaceID)
      },
    }
  }

  const transport: RemoteTransport = {
    ...(voice === undefined ? {} : { startVoice: voice.startVoice }),
    connect: () => {
      handlers?.onStatus?.({ kind: "open" })
      handlers?.onSessions?.()
    },
    close: () => {},
    setPriority: () => {},
    status: (): RemoteTransportStatus => ({ kind: open ? "open" : "closed", code: open ? 1000 : 1006, reason: "", retryable: false }),
    hasMatchingContract: () => true,
    request: async (operation, request) => {
      if (!open) return { status: "unavailable", reason: "not-connected" }
      if (engineering && operation === "meeting.revise" && request?.input?.preview && releaseMedia) {
        request.signal?.addEventListener("abort", () => { mediaAborts++ }, { once: true })
      }
      if (requestLatencyMs > 0) await new Promise((resolve) => setTimeout(resolve, requestLatencyMs))
      requestLog.push({ at: Math.round(performance.now()), operation, ...(request?.input === undefined ? {} : { input: operation.startsWith("provider.auth.") ? Object.fromEntries(Object.entries(request.input).filter(([key]) => key !== "key" && key !== "code" && key !== "inputs")) : request.input }) })
      if (operation === "session.form.list" && formListFault.remaining > 0) {
        formListFault.remaining -= 1
        if (formListFault.kind === "failed") return { status: "failed", error: { code: "internal_error", message: "Synthetic Form list failure" } }
        if (formListFault.kind === "unsupported") return { status: "failed", error: { code: "unknown_operation", message: "Synthetic Form list is not supported" } }
        if (formListFault.kind === "unknown") return { status: "unknown", error: { code: "outcome_unknown", message: "Synthetic Form list outcome unknown" } }
        return { status: "unavailable", reason: formListFault.kind === "in-flight-limit" ? "in-flight-limit" : "request-limit" }
      }
      return outcome(operation, request?.input, request?.sessionID, request?.workspaceID)
    },
  }

  const store = createRemoteStore({
    http: syntheticHttp,
    ...(accountParams.has("latencyUploadMs") ? { latencyUploadIntervalMs: Number(accountParams.get("latencyUploadMs")) } : {}),
    ...(transcriptProbe || responseProbe ? { now: () => Date.now() + probeClock, schedule: (callback: () => void, ms: number) => {
      const timer = setTimeout(callback, ms >= 1_000 ? 1 : ms)
      return () => clearTimeout(timer)
    } } : {}),
    createTransport: (deviceID, transportHandlers) => {
      transportsCreated += 1
      handlers = transportHandlers
      if (distinctMachines) return machineTransport(deviceID, transportHandlers)
      if (relayAddress !== undefined) {
        const wire = createRemoteTransport({ ...noResend, url: relayAddress.href, handlers: transportHandlers })
        return {
          ...wire,
          request: async (operation, request) => {
            if (accountParams.has("relaySessions") && ["workspace.list", "session.list", "session.status", "session.archive", "session.unarchive", "session.remove"].includes(operation)) {
              if (operation === "session.list") inventoryInputs.push(request?.input ?? {})
              return wire.request(operation, request)
            }
            if (operation !== "session.guardrail.request.reply" && operation !== "shell.output") return outcome(operation, request?.input, request?.sessionID, request?.workspaceID)
            const result = await wire.request(operation, request)
            if (result.status === "ok" && typeof request?.input?.requestID === "string") answered.add(request.input.requestID)
            return result
          },
        }
      }
      return { ...transport, request: (operation, request) => {
        deviceRequests.push({ deviceID, operation, ...(request?.sessionID === undefined ? {} : { sessionID: request.sessionID }) })
        return transport.request(operation, request)
      } }
    },
    deviceName: () => "Studio Mac",
  })

  const drop = () => {
    if (missedTerminal) {
      foregroundID = undefined
      missedTerminal = false
    }
    open = false
    handlers?.onStatus?.({ kind: "closed", code: 1006, reason: "synthetic disconnect", retryable: true })
    handlers?.onStatus?.({ kind: "connecting", attempt: 1 })
    if (accountParams.get("holdReconnect") === "1") return
    setTimeout(() => {
      open = true
      handlers?.onStatus?.({ kind: "open" })
      handlers?.onReconnect?.()
    }, 400)
  }

  const stream = () => {
    if (streamed) return
    streamed = true
    const steps: readonly unknown[] = [
      { type: "session.status", data: { sessionID, status: { type: "busy" } } },
      { type: "session.step.started", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { assistantMessageID: "msg_live", agent: "god", model } },
      { type: "session.text.started", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { assistantMessageID: "msg_live", ordinal: 0 } },
      { type: "session.text.delta", data: { assistantMessageID: "msg_live", ordinal: 0, delta: "Streaming " } },
      { type: "session.text.delta", data: { assistantMessageID: "msg_live", ordinal: 0, delta: "through " } },
      { type: "session.text.delta", data: { assistantMessageID: "msg_live", ordinal: 0, delta: "the relay." } },
      {
        type: "session.tool.success",
        durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 },
        data: { assistantMessageID: "msg_live", callID: "call_live", content: [{ type: "text", text: "bound output kept locally scrollable" }] },
      },
      {
        type: "session.text.ended",
        durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 },
        data: { assistantMessageID: "msg_live", ordinal: 0, text: "Streaming through the relay with bounded tool output." },
      },
    ]
    for (const [index, event] of steps.entries()) {
      setTimeout(() => emitEvent(sessionID, event), index * 60)
    }
  }

  const team = () => {
    emitEvent(sessionID, {
      id: "evt_team_delegate",
      type: "session.tool.success",
      durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 },
      data: { sessionID, assistantMessageID: "msg_team", callID: "call_subagent", structured: { sessionID: "ses_child", status: "running" }, content: [], executed: false },
    })
    setTimeout(() => {
      teamReported = true
      emitEvent(sessionID, {
        id: "evt_team_report",
        type: "session.synthetic",
        durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 },
        data: {
          sessionID,
          messageID: "msg_team_report",
          text: "Subagent ses_child completed.",
          metadata: { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 2 },
        },
      })
    }, 400)
  }

  const status = (running: readonly string[], attention: readonly string[], failed?: readonly string[], lost?: readonly string[]) => {
    statusRunning = new Set(running)
    statusAttention = new Set(attention)
    statusFailed = new Set(failed ?? [])
    statusLost = new Set(lost ?? [])
    const next = { running: new Set(running), attention: new Set(attention) }
    const added = [
      ...attention.filter((id) => !previousStatus.attention.has(id)).map((sessionID) => ({ category: "approval-requested" as const, sessionID })),
      ...[...previousStatus.running].filter((id) => !next.running.has(id) && !next.attention.has(id)).map((sessionID) => ({ category: "agent-completed" as const, sessionID })),
    ].map((notice) => ({ ...notice, id: `ntc_${++noticeSerial}`, createdAt: Date.now() }))
    previousStatus = next
    handlers?.onSessionStatus?.({ running, attention, ...(failed === undefined ? {} : { failed }), ...(lost === undefined ? {} : { lost }) })
    if (added.length === 0) return
    fixtureNotices = [...fixtureNotices, ...added]
    handlers?.onNotices?.({ type: "notice.added", notices: added, total: fixtureNotices.length })
    if (!pushDelivered) handlers?.onNotices?.({ type: "notice.present", items: added.map((notice) => ({ kind: "notice", notice })) })
  }

  const repositoryOptional = accountParams.get("repositoryOptional") === "1"
  const exposedStore: RemoteStore = repositoryOptional ? {
    ...store,
    repositoryRequired: false,
    createSession: async (input) => {
      if (input.workspaceID !== undefined) return store.createSession(input)
      const id = `ses_standalone_${Date.now()}`
      const created = { id, title: "Standalone chat", projectID: "global", location: { directory: "/workspace/standalone" }, time: { created: Date.now(), updated: Date.now() }, ...(input.agent ? { agent: input.agent } : {}), ...(input.model ? { model: input.model } : {}) }
      createdSessions.set(id, created)
      requestLog.push({ at: Math.round(performance.now()), operation: "session.create", input: { id, directory: "/workspace/standalone", ...(input.agent ? { agent: input.agent } : {}), ...(input.model ? { model: input.model } : {}), ...(input.prompt ? { prompt: input.prompt } : {}) } })
      const promptText = input.prompt && "text" in input.prompt ? input.prompt.text : undefined
      store.container.setState((state) => ({
        ...state,
        activeSessionID: id,
        live: { sessionID: id, status: "live", verified: true },
        selectedSessionInfo: { id, title: created.title, directory: created.location.directory, updatedAt: created.time.updated, archived: false, ...(input.agent ? { agent: input.agent } : {}), ...(input.model ? { model: input.model } : {}) },
        view: { ...createSessionView(id), messages: promptText ? [{ kind: "user", id: "msg_standalone", text: promptText, state: "pending", created: Date.now() }] : [] },
        sessions: [{ id, title: created.title, directory: created.location.directory, updatedAt: created.time.updated, archived: false }, ...state.sessions],
      }))
      handlers?.onSessions?.()
      return id
    },
  } : store

  return {
    noticeFrame: (frame: RemoteNoticeFrame) => handlers?.onNotices?.(frame),
    store: exposedStore, drop, stream, team, invalidateSessions: () => handlers?.onSessions?.(), missTerminal: () => {
      missedTerminal = true
      emitEvent(sessionID, { type: "session.execution.started", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { sessionID } })
      statusRunning = new Set()
      snapshotWatermark = nextSeq++
    }, teamCancelled: () => {
      teamCancelState = "cancelled"
      emitEvent(sessionID, { id: "evt_team_cancelled", type: "session.synthetic", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 },
        data: { sessionID, messageID: "msg_team_cancelled", text: "Subagent cancelled", metadata: { source: "subagent_notification", childID: "ses_child", type: "cancelled", revision: 3 } } })
    }, teamSettled: () => {
      teamReported = true
      secondReported = true
      teamShellKilled = true
      for (const childID of ["ses_child", "ses_second"]) emitEvent(sessionID, { id: `evt_done_${childID}`, type: "session.synthetic", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 },
        data: { sessionID, messageID: `msg_done_${childID}`, text: "Finished", metadata: { source: "subagent_notification", childID, type: "completed", revision: 2 } } })
      emitEvent(sessionID, { id: "evt_shell_finished", type: "session.synthetic", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 },
        data: { sessionID, messageID: "msg_shell_finished", text: "Shell finished", metadata: { source: "shell", shellID: "sh_team", type: "completed" } } })
    }, teamShellKilled: () => {
      teamShellKilled = true
      emitEvent(sessionID, { id: "evt_team_shell_killed", type: "session.synthetic", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 },
        data: { sessionID, messageID: "msg_team_shell_killed", text: "Shell killed", metadata: { source: "shell", shellID: "sh_team", type: "killed" } } })
    }, teamPrompt: async (id) => {
      const result = await outcome("session.prompt", { id: "msg_team_probe", text: "Follow up", delivery: "steer" }, id)
      return result.status === "failed" || result.status === "unknown" ? result.error.code : result.status
    }, createdSideChatID: () => createdSideChatID,
    status, formRequests: () => formRequests, mutationRequests: () => mutationRequests, inventoryRequests: () => inventoryInputs.length, inventoryInputs: () => inventoryInputs,
    transcriptDelta: (delta) => {
      const connected = remoteScenarioData?.name === "connected-evidence"
      const assistantMessageID = connected ? "msg_follow" : "probe_tail"
      if (!probeStarted) {
        probeStarted = true
        const agent = connected ? "YCoding" : "god"
        const input = connected && promptOutcome !== "unknown" && promptOutcome !== "hold" ? mutationRequests.findLast(row => row.operation === "session.prompt")?.input : undefined
        if (input && typeof input.id === "string" && typeof input.text === "string") {
          const inputID = input.id
          emitEvent(sessionID, { type: "session.input.admitted", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { sessionID, inputID, input: { type: "user", delivery: input.delivery, data: { text: input.text } } } })
          emitEvent(sessionID, { type: "session.input.promoted", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { sessionID, inputID } })
          emitEvent(sessionID, { type: "session.input.consumed", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { sessionID, inputIDs: [inputID] } })
          messages = [...messages, { id: inputID, type: "user", text: input.text, time: { created: 9000 } }]
        }
        if (connected) {
          emitEvent(sessionID, { type: "session.execution.started", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { sessionID } })
          status([sessionID], [])
        }
        emitEvent(sessionID, { type: "session.step.started", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { assistantMessageID, agent, model } })
        emitEvent(sessionID, { type: "session.text.started", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { assistantMessageID, ordinal: 0 } })
        if (probeText) emitEvent(sessionID, { type: "session.text.delta", data: { assistantMessageID, ordinal: 0, delta: probeText } })
        if (accountParams.has("footerContext")) emitEvent(sessionID, { type: "session.diagnostics.updated", data: { sessionID, diagnostics: { model, context: { total: 74_000, limit: 258_000 } } } })
        messages = [...messages, { id: assistantMessageID, type: "assistant", agent, model, content: [{ type: "text", text: probeText }], time: { created: connected ? 9100 : 30 } }]
        snapshotWatermark = nextSeq - 1
      }
      probeText += delta
      messages = messages.map((message) => typeof message === "object" && message !== null && Reflect.get(message, "id") === assistantMessageID
        ? { ...message, content: [{ type: "text", text: probeText }] } : message)
      emitEvent(sessionID, { type: "session.text.delta", data: { assistantMessageID, ordinal: 0, delta } })
    },
    transcriptRefresh: async () => {
      probeClock += 11_000
      probeCaptured = "fresh"
      handlers?.onSessions?.()
      await store.reloadMessages()
    },
    readingTail: async (kind) => {
      const data = { sessionID, assistantMessageID: "probe_tail", callID: "call_reading" }
      if (kind === "progress") {
        emitEvent(sessionID, { type: "session.tool.input.started", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { ...data, name: "shell" } })
        emitEvent(sessionID, { type: "session.tool.called", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { ...data, input: { command: "bun test scoped" }, executed: false } })
        emitEvent(sessionID, { type: "session.tool.progress", data: { ...data, structured: {}, content: [{ type: "text", text: "Progress output ".repeat(100) }] } })
        messages = messages.map((message) => typeof message === "object" && message !== null && Reflect.get(message, "id") === "probe_tail" ? { ...message, content: [{ type: "text", text: probeText }, { type: "tool", id: "call_reading", name: "shell", state: { status: "running", input: { command: "bun test scoped" }, structured: {}, content: [{ type: "text", text: "Progress output ".repeat(100) }] } }] } : message)
      }
      if (kind === "decisions") {
        readingDecision = true
        emitEvent(sessionID, { type: "todo.updated", data: { sessionID, todos: Array.from({ length: 4 }, (_, index) => ({ content: `Reading task ${index}`, status: "in_progress", priority: "high" })) } })
        emitEvent(sessionID, { type: "form.created", data: { form: readingForm } })
      }
      if (kind === "settle") {
        probeClock += 11_000
        emitEvent(sessionID, { type: "session.tool.success", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { ...data, structured: {}, content: [{ type: "text", text: "Focused checks passed" }] } })
        emitEvent(sessionID, { type: "session.step.ended", durable: { aggregateID: sessionID, seq: nextSeq++, version: 1 }, data: { sessionID, assistantMessageID: "probe_tail", finish: "stop", cost: 0, tokens: { input: 100, output: 10, reasoning: 0, cache: { read: 0, write: 0 } } } })
        messages = messages.map((message) => typeof message === "object" && message !== null && Reflect.get(message, "id") === "probe_tail" ? { ...message, content: [{ type: "text", text: probeText }, { type: "tool", id: "call_reading", name: "shell", state: { status: "completed", input: { command: "bun test scoped" }, structured: {}, content: [{ type: "text", text: "Focused checks passed" }] } }], time: { created: 30, completed: Date.now() + probeClock } } : message)
      }
      snapshotWatermark = nextSeq - 1
      if (kind === "idle") {
        emitEvent(sessionID, { type: "session.execution.succeeded", data: { sessionID } })
        status([], [])
        handlers?.onSessions?.()
      }
      if (kind === "epoch") { sourceEpoch = "epoch_reading"; await store.reloadMessages() }
    },
    responseSnapshot: async (projected, captured, running) => {
      messages = projected
      responseCaptured = captured
      snapshotWatermark = nextSeq++
      probeClock += 11_000
      emitEvent(sessionID, { type: running ? "session.execution.started" : "session.execution.succeeded", data: { sessionID } })
      status(running ? [sessionID] : [], [])
      handlers?.onSessions?.()
      await store.reloadMessages()
    },
    operationReport: () => ({ transports: transportsCreated, operations: Object.fromEntries(operationCounts) }),
    assessQuestion: (assessment) => {
      questionAssessment = assessment
      emitEvent(sessionID, { type: "form.assessed", data: { id: form.id, sessionID, assessment } })
    },
  }
}

if (accountParams.get("grades") === "1") messages = [...messages, {
  id: "msg_decision_grades", type: "assistant", time: { created: 6, completed: 7 },
  content: [{ type: "tool", id: "call_decision_grades", name: "decision", state: {
    status: "completed", input: { provider: "agent" },
    structured: { response: { answers: [{ name: "action", type: "choice", choice: null, grades: fixtureGrades }] } },
    content: [{ type: "text", text: "The helper completed its judgments." }],
  } }],
}]

const fixture = createFixtureStore()
if (paletteAcceptance) Object.assign(window, { remoteAcceptance: {
  read: (operation: "provider.auth.list" | "workspace.list" | "session.list", mode: "held" | "failed" | "unknown" | "ready") => {
    if (mode === "ready") {
      acceptanceReadModes.delete(operation)
      acceptanceReadWaiters.get(operation)?.forEach((release) => release())
      acceptanceReadWaiters.delete(operation)
    } else acceptanceReadModes.set(operation, mode)
  },
  scope: (kind: "session" | "device" | "generation") => fixture.store.container.setState((state) => ({
    ...state,
    ...(kind === "session" ? { activeSessionID: "ses_child", live: { sessionID: "ses_child", status: "live", verified: true } as const, selectedSessionInfo: state.selectedSessionInfo ? { ...state.selectedSessionInfo, id: "ses_child", title: "Child: fix flaky suite" } : undefined, view: state.view ? { ...state.view, id: "ses_child" } : undefined } : {}),
    ...(kind === "device" ? { activeDeviceID: "dev_laptop" } : {}),
    ...(kind === "generation" ? { generation: state.generation + 1 } : {}),
  })),
} })
Object.assign(window, { remoteComposerState: (mode: "prediction" | "upload" | "catalog-error" | "fallback" | "queued") => fixture.store.container.setState((state) => ({
  ...state,
  ...(mode === "queued" ? { drafts: { ...state.drafts, [sessionID]: "Follow up after current step" }, queuedPromptDrafts: { ...state.queuedPromptDrafts, [sessionID]: "Follow up after current step" } } : {}),
  ...(mode === "upload" ? { upload: { sessionID, name: "capture.png", percent: 25 } } : {}),
  ...(mode === "catalog-error" ? { catalogs: Object.fromEntries(Object.entries(state.catalogs).map(([key, value]) => [key, { ...value, status: "error", message: "Catalog could not be loaded" }])) } : {}),
  ...(mode === "fallback" && state.selectedSessionInfo ? { selectedSessionInfo: { ...state.selectedSessionInfo, model: { providerID: "openrouter", id: "perceptron/perceptron-mk1.5" } } } : {}),
  ...(mode === "prediction" && state.view ? { view: { ...state.view, status: "idle", messages: [{ kind: "assistant", id: "msg_keyboard_prediction", created: 1, completed: 2, parts: [{ kind: "text", ordinal: 0, text: "The build is fixed." }] }], prediction: { sessionID, sourceMessageID: "msg_keyboard_prediction", text: "Run the focused tests" } } } : {}),
})) })
Object.assign(window, { transcriptDelta: fixture.transcriptDelta, transcriptRefresh: fixture.transcriptRefresh, responseSnapshot: fixture.responseSnapshot, responseStatus: () => fixture.store.state().view?.status, remoteDisconnect: fixture.drop })
Object.assign(window, { remoteReadingTail: fixture.readingTail, scriptReply: (text: string) => { scriptedReplies.push(text) } })
Object.assign(window, { remoteQuestionAssessment: fixture.assessQuestion })
Object.assign(window, { providerAuthState: () => fixture.store.state(), remoteConnect: (id: string) => fixture.store.connect(id), remoteDisconnectDevice: () => fixture.store.disconnect() })
Object.assign(window, { remoteQuotaNotice: (frame: RemoteNoticeFrame) => fixture.noticeFrame(frame) })
Object.assign(window, { remoteSetDefer: fixture.store.setDefer, remoteReloadMessages: fixture.store.reloadMessages })
Object.assign(window, { remoteOfflineInventory: () => { sessionInventoryOffline = true; fixture.invalidateSessions() } })
Object.assign(window, { remoteInventoryReport: () => ({ requests: fixture.inventoryRequests(), rows: fixture.store.state().sessions.length,
  groups: fixture.store.state().sessionGroups.length, next: fixture.store.state().sessionHasNext,
  first: fixture.store.state().sessions[0]?.id, last: fixture.store.state().sessions.at(-1)?.id, inputs: fixture.inventoryInputs(),
  firstListed: fixture.store.state().sessions.find((session) => session.id.startsWith("ses_inventory_"))?.id,
  workspaceRequests: fixture.inventoryInputs().filter((input) => input.workspace !== undefined).length,
  listStatus: fixture.store.state().sessionListStatus }), remoteInvalidateSessions: fixture.invalidateSessions })

/** Picks the device and session a user would pick, so the fixture opens on a live workspace. */
async function openFixtureWorkspace(store: RemoteStore) {
  await store.load()
  const requestedDevice = accountParams.get("device_id") ?? "dev_studio"
  if (!distinctMachines && devices.some((device) => device.id === requestedDevice && device.status === "active" && device.online) && store.state().activeDeviceID !== requestedDevice) store.connect(requestedDevice)
  for (let attempt = 0; attempt < 40 && store.state().sessions.length === 0; attempt += 1) {
    await new Promise((resolve) => setTimeout(resolve, 50))
  }
  if (!accountParams.has("noSelection") && !remoteScenarioData?.noSelection && !accountParams.has("session_id") && store.state().activeSessionID === undefined) await store.selectSession(sessionID)
  if (transcriptProbe) fixture.transcriptDelta("")
}

/** Selects the fixture device and lets the real store settle its rejected list read. */
async function openFixtureUnavailableWorkspace(store: RemoteStore) {
  await store.load()
  if (store.state().activeDeviceID !== "dev_studio") store.connect("dev_studio")
}

/**
 * The fixture drives the workspace into a live session, but an account-state scenario owns
 * the account surfaces: forcing a connection after a rejected or unavailable account answer
 * would paint the very state the scenario exists to disprove.
 */
if (deviceMode !== null) void fixture.store.load()
else if (accountMode === "ok" && (connectionMode === "offline" || emptyBackend)) void openFixtureUnavailableWorkspace(fixture.store)
else if (accountMode === "ok") void openFixtureWorkspace(fixture.store)
else void fixture.store.load()

/**
 * Verification helper for the 320px transcript overflow. A page-level `scrollWidth`
 * above the viewport width means an unbroken token escaped its container, so a browser
 * check reads `window.remoteOverflowReport()` at each width instead of pasting a probe.
 */
function remoteOverflowReport() {
  const documentElement = document.documentElement
  const offenders = [...document.body.querySelectorAll("*")].flatMap((element) => {
    if (!escapesClipping(element)) return []
    const style = getComputedStyle(element)
    const contained = style.overflowX !== "visible" || style.overflowY !== "visible"
    const box = element.getBoundingClientRect()
    const protrudes = box.right > documentElement.clientWidth + 0.5
    const contentEscapes = box.left + element.scrollWidth > documentElement.clientWidth + 0.5
    if (!protrudes && !(contentEscapes && !contained)) return []
    const classes = (element.getAttribute("class") ?? "").split(" ").filter(Boolean).join(".")
    return [{ element: `${element.tagName.toLowerCase()}${classes.length === 0 ? "" : `.${classes}`}`, protrudes, textOverflow: !contained }]
  })
  const shellCommand = [...document.querySelectorAll(".shell__header code")].find((element) =>
    (element.textContent ?? "").includes("REMOTE_DENIAL"),
  )
  const shellOutput = [...document.querySelectorAll("pre.output")].find((element) =>
    (element.textContent ?? "").includes("REMOTE_DENIAL"),
  )
  const outputCode = shellOutput?.querySelector("code")
  return {
    width: window.innerWidth,
    documentScrollWidth: documentElement.scrollWidth,
    fits: documentElement.scrollWidth <= documentElement.clientWidth,
    offenders,
    inline: shellCommand === undefined ? undefined : {
      whiteSpace: getComputedStyle(shellCommand).whiteSpace,
      clipped: shellCommand.scrollWidth > shellCommand.clientWidth + 1,
      laidOut: shellCommand.scrollHeight <= shellCommand.clientHeight + 1,
    },
    preformatted: shellOutput === undefined || outputCode == null ? undefined : {
      overflowX: getComputedStyle(shellOutput).overflowX,
      codeWhiteSpace: getComputedStyle(outputCode).whiteSpace,
      scrolls: shellOutput.scrollWidth > shellOutput.clientWidth + 1,
    },
  }
}

/** Walks up to the body: a scroll or hidden ancestor already contains the element. */
function escapesClipping(element: Element): boolean {
  let node = element.parentElement
  while (node !== null && node !== document.body) {
    if (getComputedStyle(node).overflowX !== "visible") return false
    node = node.parentElement
  }
  return true
}

/**
 * Verification helper for the paged terminal output. A browser check reads
 * `window.remoteShellOutputReport()` instead of pasting DOM queries, so the report
 * describes exactly what the real shell and tool components rendered: the text the client
 * holds, the device-limit notice, the page control, and the current request state.
 */
function remoteShellOutputReport() {
  return [...document.querySelectorAll(".transcript-shell-output")].map((element) => {
    const container = element.closest(".shell, .phone-shell, .transcript-tool")
    return {
      container: container?.matches(".shell, .phone-shell") ? "shell" : "tool",
      command:
        container?.querySelector(".shell__header code, .phone-shell > button code")?.textContent ??
        container?.querySelector(".transcript-tool__name")?.textContent ??
        "",
      output: element.querySelector("pre.output code")?.textContent ?? undefined,
      notices: [...element.querySelectorAll("p.shell__pending")].map((node) => node.textContent ?? ""),
      buttons: [...element.querySelectorAll("button")].map((node) => (node.textContent ?? "").trim()),
    }
  })
}

/** Browser-only readout of the synthetic native Form transport and rendered inputs. */
function remoteFormReport() {
  return {
    requests: fixture.formRequests(),
    forms: [...document.querySelectorAll(".request form")].map((element) => ({
      title: element.querySelector(".request__header span")?.textContent ?? "",
      controls: [...element.querySelectorAll("input, textarea, button")].map((control) => ({
        type: control instanceof HTMLInputElement ? control.type : control instanceof HTMLTextAreaElement ? "textarea" : "button",
        name: control.getAttribute("name"),
        label: control.closest("label")?.textContent?.trim(),
        value: control instanceof HTMLInputElement || control instanceof HTMLTextAreaElement ? control.value : control.textContent?.trim(),
        checked: control instanceof HTMLInputElement ? control.checked : undefined,
        disabled: control instanceof HTMLInputElement || control instanceof HTMLTextAreaElement || control instanceof HTMLButtonElement ? control.disabled : undefined,
      })),
    })),
  }
}

function remoteMutationReport() {
  return fixture.mutationRequests()
}

;(window as typeof window & { remoteShellOutputReport?: typeof remoteShellOutputReport }).remoteShellOutputReport =
  remoteShellOutputReport

;(window as typeof window & { remoteOverflowReport?: typeof remoteOverflowReport }).remoteOverflowReport =
  remoteOverflowReport

;(window as typeof window & { remoteFormReport?: typeof remoteFormReport }).remoteFormReport = remoteFormReport
;(window as typeof window & { remoteMutationReport?: typeof remoteMutationReport }).remoteMutationReport = remoteMutationReport
;(window as typeof window & { remoteOperationReport?: typeof fixture.operationReport }).remoteOperationReport = fixture.operationReport
;(window as typeof window & { remoteTeamControl?: { cancelled: typeof fixture.teamCancelled; settled: typeof fixture.teamSettled; shellKilled: typeof fixture.teamShellKilled; prompt: typeof fixture.teamPrompt; createdID: typeof fixture.createdSideChatID } }).remoteTeamControl = {
  cancelled: fixture.teamCancelled, settled: fixture.teamSettled, shellKilled: fixture.teamShellKilled, prompt: fixture.teamPrompt, createdID: fixture.createdSideChatID,
}
;(window as typeof window & { remoteStatus?: typeof fixture.status }).remoteStatus = fixture.status
;(window as typeof window & { remoteMissTerminal?: typeof fixture.missTerminal }).remoteMissTerminal = fixture.missTerminal

const fixtureView = remoteScenarioData?.view ?? new URLSearchParams(window.location.search).get("view") ?? "chat"
const fixtureSelection = fixtureView === "chat" && !accountParams.has("noSelection") && !remoteScenarioData?.noSelection && !emptyBackend
const fixturePath = fixtureView === "chat" ? fixtureSelection ? "/remote/session" : "/remote" : `/remote/${fixtureView}`
const fixtureSearch = new URLSearchParams(window.location.search)
if (fixtureSelection) {
  if (!fixtureSearch.has("session_id")) fixtureSearch.set("session_id", sessionID)
  if (!fixtureSearch.has("device_id")) fixtureSearch.set("device_id", "dev_studio")
}
const fixtureHash = window.location.hash || remoteScenarioData?.hash || ""
window.history.replaceState(null, "", `${fixturePath}?${fixtureSearch}${fixtureHash}`)

function FixturePage() {
  onMount(() => {
    if (remoteScenarioData?.openControl !== "enrollment" || remoteScenarioData.viewport === 390) return
    let attempts = 0
    const open = () => {
      attempts += 1
      const button = [...document.querySelectorAll<HTMLButtonElement>("button")]
        .find((button) => button.textContent?.includes("Create enrollment code"))
      if (button === undefined) document.querySelectorAll<HTMLElement>("details.preferences__more:not([open]) > summary").forEach((summary) => summary.click())
      if (button !== undefined) button.click()
      if (button !== undefined || attempts === 600) clearInterval(timer)
    }
    const timer = setInterval(open, 50)
    open()
  })
  return (
    <div class="fixture">
      <Show when={!acceptedPreview && remoteScenarioData?.name !== "connected-evidence"}>
      <p class="fixture__banner" role="status">
        {relayAddress === undefined
          ? "Synthetic fixture build — transport and account calls are local stubs. Not a real session, account, or relay."
          : "Verification fixture — account and session reads are synthetic; guardrail replies and shell output use a loopback relay socket."}
      </p>
      <div class="fixture__controls">
        <button type="button" class="button button--secondary button--small" onClick={() => fixture.stream()}>
          Simulate streaming step
        </button>
        <button type="button" class="button button--secondary button--small" onClick={() => fixture.drop()}>
          Simulate disconnect and reconnect
        </button>
        <button type="button" class="button button--secondary button--small" onClick={() => fixture.team()}>
          Simulate subagent handoff
        </button>
        <button type="button" class="button button--secondary button--small" onClick={() => fixture.status([], [sessionID, "ses_archived"])}>
          Simulate status change
        </button>
      </div>
      </Show>
      <App createRemoteStore={() => fixture.store} />
    </div>
  )
}

const root = document.getElementById("app")
if (!root) throw new Error("Missing fixture root")
if (accountParams.has("inspectOffice")) {
  const { default: Phaser } = await import("phaser")
  const original: unknown = Reflect.get(Phaser.Game.prototype, "start")
  if (typeof original !== "function") throw new Error("Office game hook unavailable")
  Reflect.set(Phaser.Game.prototype, "start", function (this: Phaser.Game) {
    original.call(this)
    const mounts = Reflect.get(window, "__officeMounts")
    Object.assign(window, { __officeGame: this, __officeMounts: (typeof mounts === "number" ? mounts : 0) + 1 })
  })
}
pwaInstall.start()
render(
  () => (
    <ThemeProvider>
      <FixturePage />
    </ThemeProvider>
  ),
  root,
)
