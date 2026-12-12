import { describe, expect, test } from "bun:test"
import { declarationsWhere, parseStylesheet, readStylesheet, type Declarations, type Stylesheet } from "../../styles/css-rules"
import { readReviewItems, type AssistantPart, type PendingRequestView, type SessionView } from "../projection"
import { parseSessionStatus, readSessionInfo, type SessionInfoView } from "../store"
import { relayCloseText, sessionStateChips } from "../view-model"
import { partKey, toolPartExpanded } from "./conversation"
import { notificationAge } from "./notifications"
import {
  awaitsApproval,
  connectionStatusView,
  filterSessions,
  prioritizePanelSessions,
  sessionChips,
  sessionNeedsAttention,
  sessionCompanionSummary,
  remoteSurfaceComposition,
  summarizeSession,
} from "./shell-model"

/**
 * The composition rules the approved remote surface adds. Each rule is a decision the
 * workspace makes about real relay state, so it is asserted here as behavior and proved
 * again in a real browser against the fixture build
 * (`output/remote-redesign/check.ts`).
 */

const session = (patch: Partial<SessionInfoView> = {}): SessionInfoView => ({
  id: "ses_a",
  title: "Stream remote output safely",
  updatedAt: 1_700_000_000_000,
  archived: false,
  ...patch,
})

const view = (patch: Partial<SessionView> = {}): SessionView => ({
  id: "ses_a",
  status: "idle",
  messages: [],
  requests: [],
  unhandledEvents: 0,
  ...patch,
})

test("session navigation prioritizes needs action, running, pinned, then remaining sessions stably", () => {
  const rows = [session({ id: "idle" }), session({ id: "pinned", pinnedAt: 2 }), session({ id: "running", running: true, pinnedAt: 3 }), session({ id: "waiting", attention: true, running: true }), session({ id: "idle2" })]
  expect(prioritizePanelSessions(rows, undefined).map((item) => item.id)).toEqual(["waiting", "running", "pinned", "idle", "idle2"])
  expect(rows.map((item) => item.id)).toEqual(["idle", "pinned", "running", "waiting", "idle2"])
  expect(prioritizePanelSessions([session({ id: "idle" }), session()], view({ requests: [{ kind: "permission", id: "per_1", action: "shell", resources: [], askedAt: 0 }] })).map((item) => item.id)).toEqual(["ses_a", "idle"])
})

test("Session companion reports only current measured context, effective autonomy and active goal", () => {
  const model = { providerID: "openai", id: "model" }
  const current = view({ model, contextWindow: { model, used: 24_000, limit: 128_000 }, autonomy: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual", goal: { text: "Ship", status: "active", iteration: 2, noProgress: 0, maxNoProgress: 5 } } })
  expect(sessionCompanionSummary(current)).toMatchObject({ contextLabel: "19% used", contextTokens: "24K / 128K tokens", contextUsed: "24K", contextCapacity: "128K", contextFraction: 24_000 / 128_000, autonomyLabel: "Approval: Always Ask", goalText: "Ship", goalIteration: 2 })
  expect(sessionCompanionSummary(undefined)).toBeUndefined()
  expect(sessionCompanionSummary(view())?.contextLabel).toBeUndefined()
  expect(sessionCompanionSummary(view())?.contextUsed).toBeUndefined()
})

describe("screen-specific workspace composition", () => {
  test("keeps the composer only on a selected conversation", () => {
    expect(remoteSurfaceComposition("/remote/session", true)).toEqual({ showComposer: true })
    expect(remoteSurfaceComposition("/remote", true)).toEqual({ showComposer: false })
    expect(remoteSurfaceComposition("/remote", false)).toEqual({ showComposer: false })
    expect(remoteSurfaceComposition("/remote/sessions", true)).toEqual({ showComposer: false })
    expect(remoteSurfaceComposition("/remote/settings", true)).toEqual({ showComposer: false })
  })
})

describe("connection status", () => {
  test("adds no diagnostic detail while the connection is healthy, even after a drop", () => {
    const healthy = { connection: { kind: "connected", deviceName: "Studio Mac" }, transportKind: "open", activeDeviceID: "dev_studio", advertised: 3 } as const
    expect(connectionStatusView(healthy)).toBeUndefined()
    expect(connectionStatusView({ ...healthy, lastRelayDrop: { code: 1012, reason: "Relay restarted" } })).toBeUndefined()
  })

  test("still states a connected device whose transport is not open", () => {
    const strip = connectionStatusView({
      connection: { kind: "connected", deviceName: "Studio Mac" }, transportKind: "reconnecting", activeDeviceID: "dev_studio", advertised: 3,
    })
    expect(strip?.tone).toBe("online")
    expect(strip?.body).toContain("Studio Mac")
    expect(strip?.showReconnect).toBe(true)
  })

  test("offers Reconnect for a device that stopped reporting", () => {
    const strip = connectionStatusView({
      connection: { kind: "offline", deviceName: "Studio Mac" },
      transportKind: "closed",
      activeDeviceID: "dev_studio",
      advertised: 3,
    })
    expect(strip?.tone).toBe("offline")
    expect(strip?.body).toContain("Studio Mac is not reachable")
    expect(strip?.showReconnect).toBe(true)
  })

  test("keeps the shipped retry while a connected device is re-connecting", () => {
    const strip = connectionStatusView({
      connection: { kind: "connecting" },
      transportKind: "reconnecting",
      activeDeviceID: "dev_laptop",
      advertised: 3,
    })
    expect(strip?.showReconnect).toBe(true)
  })

  test("keeps the latest browser relay close code and reason in the compact connection status", () => {
    const drop = { code: 1012, reason: "Relay restarted" }
    const reconnecting = connectionStatusView({
      connection: { kind: "connecting" }, transportKind: "reconnecting", activeDeviceID: "dev_studio", advertised: 2, lastRelayDrop: drop,
    })
    expect(reconnecting?.body).toBe("Connecting — Opening the relay connection. · Last browser relay drop (1012): Relay restarted")
    expect(reconnecting?.body).not.toContain("Machine disconnected")
    const failedRead = connectionStatusView({
      connection: { kind: "error", message: "Session list: the backend rejected this read" },
      transportKind: "open", activeDeviceID: "dev_studio", advertised: 2, lastRelayDrop: drop,
    })
    expect(failedRead?.body).toBe("Connection error — Session list: the backend rejected this read · Last browser relay drop (1012): Relay restarted")
    const closed = connectionStatusView({
      connection: { kind: "error", message: "Relay restarted" },
      transportKind: "closed", activeDeviceID: "dev_studio", advertised: 2, lastRelayDrop: drop,
    })
    expect(closed?.body).toBe("Connection error — Relay restarted · Last browser relay drop (1012)")
  })

  test.each([
    ["EPOCH", "The relay ended this connection's epoch (EPOCH, no stage reported)"],
    ["EPOCH:agent-lost", "The machine's connection to the relay was lost (EPOCH · agent-lost)"],
    ["EPOCH:source-epoch-changed", "YCoding on the machine restarted (EPOCH · source-epoch-changed)"],
    ["EPOCH:carrier-missing", "The relay ended this connection's epoch (EPOCH · carrier-missing)"],
    ["LIMIT:budget-forward", "A relay limit was reached (LIMIT · budget-forward)"],
  ])("states the relay close reason %p with its meaning and the reason received", (reason, text) => {
    const drop = { code: 1012, reason }
    const reconnecting = connectionStatusView({
      connection: { kind: "connecting" }, transportKind: "reconnecting", activeDeviceID: "dev_studio", advertised: 2, lastRelayDrop: drop,
    })
    expect(reconnecting?.body).toBe(`Connecting — Opening the relay connection. · Last browser relay drop (1012): ${text}`)
    const closed = connectionStatusView({
      connection: { kind: "error", message: relayCloseText(reason) }, transportKind: "closed", activeDeviceID: "dev_studio", advertised: 2, lastRelayDrop: drop,
    })
    expect(closed?.body).toBe(`Connection error — ${text} · Last browser relay drop (1012)`)
  })

  test("offers nothing to retry before any device has reported", () => {
    const strip = connectionStatusView({
      connection: { kind: "connecting" },
      transportKind: "connecting",
      activeDeviceID: "dev_laptop",
      advertised: 0,
    })
    expect(strip?.showReconnect).toBe(false)
  })

  test("explains that a signed-in account without a machine needs enrollment", () => {
    const strip = connectionStatusView({
      connection: { kind: "no-device-enrolled" },
      transportKind: "idle",
      advertised: 0,
    })
    expect(strip?.body).toContain("No machine enrolled")
    expect(strip?.showReconnect).toBe(false)
  })

  test("never offers a reconnect without a device to reconnect", () => {
    const strip = connectionStatusView({
      connection: { kind: "signed-out" },
      transportKind: "closed",
      advertised: 0,
    })
    expect(strip?.showReconnect).toBe(false)
    expect(strip?.tone).toBe("offline")
  })

  test("reports a deployment without remote access as unavailable, not offline", () => {
    const strip = connectionStatusView({
      connection: { kind: "unavailable", reason: "not-configured" },
      transportKind: "idle",
      advertised: 0,
    })
    expect(strip?.tone).toBe("attention")
    expect(strip?.body).toContain("not available yet")
  })
})

describe("resident session filter", () => {
  const sessions = [
    session({ id: "ses_a", title: "Stream remote output safely", agent: "god", modelLabel: "openai/gpt-6" }),
    session({ id: "ses_b", title: "Archived: release notes", archived: true }),
    session({ id: "ses_c", title: "Child: fix flaky suite", agent: "tester" }),
  ]

  test("returns every resident session for an empty filter", () => {
    expect(filterSessions(sessions, "").length).toBe(3)
    expect(filterSessions(sessions, "   ").length).toBe(3)
  })

  test("matches title, agent, and model without regard to case", () => {
    expect(filterSessions(sessions, "REMOTE").map((entry) => entry.id)).toEqual(["ses_a"])
    expect(filterSessions(sessions, "tester").map((entry) => entry.id)).toEqual(["ses_c"])
    expect(filterSessions(sessions, "gpt-6").map((entry) => entry.id)).toEqual(["ses_a"])
  })

  test("returns nothing for a filter that matches nothing, so the caller can say so", () => {
    expect(filterSessions(sessions, "no such session")).toEqual([])
  })

  test("filters the backend session set by running and idle state", () => {
    const classified = [
      session({ id: "ses_running", running: true }),
      session({ id: "ses_idle", running: false }),
      session({ id: "ses_archived", archived: true }),
    ]
    expect(filterSessions(classified, "", "running").map((entry) => entry.id)).toEqual(["ses_running"])
    expect(filterSessions(classified, "", "idle").map((entry) => entry.id)).toEqual(["ses_idle"])
    expect(filterSessions(classified, "", "all")).toHaveLength(3)
  })

  test("waiting, running and idle filters are exclusive and retain activity order over pins", () => {
    const rows = [
      session({ id: "ses_wait", running: true, attention: true }),
      session({ id: "ses_running", running: true }),
      session({ id: "ses_lost", attention: true }),
      session({ id: "ses_failed", attention: true, failed: true }),
      session({ id: "ses_loss", attention: true, lost: true }),
      session({ id: "ses_idle", pinnedAt: 1 }),
      session({ id: "ses_archived", archived: true }),
    ]
    expect(filterSessions(rows, "", "waiting").map((row) => row.id)).toEqual(["ses_wait", "ses_lost"])
    expect(filterSessions(rows, "", "running").map((row) => row.id)).toEqual(["ses_running"])
    expect(filterSessions(rows, "", "idle").map((row) => row.id)).toEqual(["ses_failed", "ses_loss", "ses_idle"])
    expect(filterSessions(rows, "").map((row) => row.id)).toEqual(rows.map((row) => row.id))
  })
})

describe("pinned sessions", () => {
  test("keeps pinned sessions in the reported activity order", () => {
    const listed = [
      session({ id: "ses_recent" }),
      session({ id: "ses_pinned_late", pinnedAt: 2_000 }),
      session({ id: "ses_older" }),
      session({ id: "ses_pinned_early", pinnedAt: 1_000 }),
    ]
    expect(filterSessions(listed, "").map((entry) => entry.id)).toEqual([
      "ses_recent",
      "ses_pinned_late",
      "ses_older",
      "ses_pinned_early",
    ])
  })

  test("labels a pinned session", () => {
    expect(sessionStateChips(summarizeSession(session({ pinnedAt: 1_000 }), undefined))).toContainEqual({
      label: "Pinned",
      tone: "neutral",
    })
    expect(sessionStateChips(summarizeSession(session(), undefined)).map((chip) => chip.label)).not.toContain("Pinned")
  })

  test("reads the server pin time from the session list", () => {
    expect(readSessionInfo({ id: "ses_a", time: { updated: 5, pinned: 3 } })?.pinnedAt).toBe(3)
    expect(readSessionInfo({ id: "ses_a", time: { updated: 5 } })?.pinnedAt).toBeUndefined()
  })
})

describe("session summary", () => {
  test("includes verified project membership without changing unassociated sessions", () => {
    const pinned = session({ pinnedAt: 1_000 })
    const active = view({ autonomy: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual" } })
    expect(sessionChips(pinned, active, { role: "master", name: "Atlas" }).map((chip) => chip.label)).toEqual(["Pinned", "Master · Atlas", "Approval: Always Ask", "Sandboxed"])
    expect(sessionChips(pinned, active, { role: "member", name: "Atlas" })).toContainEqual({ label: "Member · Atlas", tone: "neutral" })
    expect(sessionChips(pinned, active).map((chip) => chip.label)).toEqual(["Pinned", "Approval: Always Ask", "Sandboxed"])
  })
    test("new-session composer uses a compact neutral repository picker, preserves accessible required state, and draws a green focus ring", async () => {
    const newSessionSource = await Bun.file(new URL("./new-session.tsx", import.meta.url)).text()
    expect(newSessionSource).not.toContain("new-session-composer__brand")
    expect(newSessionSource).not.toContain("A LITTLE CONTEXT. A CLEAR NEXT STEP.")
    expect(newSessionSource).not.toContain("Start a standalone draft")
    expect(newSessionSource).toContain("phoneSummary")
    expect(newSessionSource).toContain("required={repositoryRequired()}")
    expect(newSessionSource).toContain("describedBy={helperId}")
    expect(newSessionSource).toContain('badge={display().repositoryHighlight ? "Required" : undefined}')

    const composerCss = parseStylesheet("composer.css", await Bun.file(new URL("./composer.css", import.meta.url)).text())
    const slot = declarationsWhere(composerCss, (rule) => rule.header === ".new-session-composer__repository > :is(.mini-picker, .loading-placeholder--repository)")
    expect(slot.flex).toBe("0 1 18rem")
    const trigger = declarationsWhere(composerCss, (rule) => rule.header === ".new-session-composer__repository .mini-picker__trigger")
    expect(trigger).toMatchObject({ "border-radius": "var(--yc-radius-control)", border: "var(--yc-border-width) solid var(--yc-line-field)", background: "var(--yc-plane-raised)", color: "var(--yc-ink)" })
    const requiredButton = declarationsWhere(composerCss, (rule) => rule.header === ".new-session-composer__repository--required .mini-picker__trigger")
    expect(requiredButton.background).toBeUndefined()
    expect(requiredButton.color).toBeUndefined()
    expect(requiredButton["border-color"]).toBe("var(--yc-line-field)")
    expect(requiredButton["font-weight"]).toBe("var(--yc-weight-semibold)")
    const refreshPrimary = declarationsWhere(composerCss, (rule) => rule.header === ".new-session-composer__refresh--primary")
    expect(refreshPrimary).toMatchObject({ "border-color": "var(--yc-line-field)", background: "var(--yc-plane-hover)", color: "var(--yc-ink)" })
    const focusRule = declarationsWhere(composerCss, (rule) => rule.header === ".new-session-composer__repository :is(.mini-picker__trigger, .new-session-composer__refresh):focus-visible")
    expect(focusRule.outline).toBe("2px solid var(--yc-focus)")
    expect(focusRule["outline-offset"]).toBe("2px")
    expect(composerCss.rules.filter((rule) => rule.header.includes("new-session-composer__repository") || rule.header.includes("new-session-composer__refresh")).flatMap((rule) => Object.values(rule.declarations)).filter((value) => /--yc-(green|mint)-solid/.test(value))).toEqual([])
    const labelAlign = declarationsWhere(composerCss, (rule) => rule.header === ".new-session-composer__repository .mini-picker__trigger span")
    expect(labelAlign["text-align"]).toBe("start")
  })
  test("keeps archived ahead of the live report", () => {
    expect(summarizeSession(session({ archived: true, running: true }), undefined).status).toBe("archived")
  })

  test("takes the running report the device published", () => {
    expect(summarizeSession(session({ running: true }), undefined).status).toBe("running")
    expect(summarizeSession(session({ running: false }), undefined).status).toBe("idle")
  })

  test("merges the selected session's autonomy, agent, and model", () => {
    const summary = summarizeSession(
      session({ agent: "god", modelLabel: "openai/gpt-6" }),
      view({ autonomy: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual", goal: { text: "Ship it", status: "active", iteration: 1, noProgress: 0, maxNoProgress: 5 } } }),
    )
    expect(summary.status).toBe("idle")
    expect(summary.autonomy).toBe("normal")
    expect(summary.goalActive).toBe(true)
    expect([summary.permissions, summary.guardrails, summary.answers]).toEqual(["manual", "manual", "manual"])
    expect("guardrailsEnforced" in summary).toBe(false)
    expect(summary.agent).toBe("god")
    expect(summary.model).toBe("openai/gpt-6")
    expect(summary.updatedAt).toBe("2023-11-14T22:13:20.000Z")
  })

  test("summary modes, execution and sleep come from effective values, naming inherited automation instead of Manual", () => {
    const summary = summarizeSession(session({}), view({ autonomy: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "auto", effective: { permissions: "auto", guardrails: "manual", answers: "auto", inherited: { permissions: "ses_parent" }, deferred: true, guardrailsEnabled: true, execution: "full_access" } } }))
    expect([summary.permissions, summary.guardrails, summary.answers, summary.execution]).toEqual(["auto", "manual", "auto", "full_access"])
    expect(summary.deferred).toBe(true)
  })

  test("does not take another session's live view", () => {
    const summary = summarizeSession(session({ id: "ses_other" }), view({ id: "ses_a", status: "running" }))
    expect(summary.status).toBe("idle")
    expect(summary.autonomy).toBeUndefined()
  })
})

describe("waiting for a decision", () => {
  const permission: PendingRequestView = {
    kind: "permission",
    id: "per_1",
    action: "shell",
    resources: ["bun test *"],
    askedAt: 0,
  }
  const form: PendingRequestView = {
    kind: "form",
    id: "frm_1",
    form: { id: "frm_1", sessionID: "ses_a", title: "Scope", metadata: { kind: "question" }, fields: [{ key: "q0", type: "string", title: "Reload what?" }] },
    askedAt: 0,
  }

  test("counts an unanswered approval the loaded view reports", () => {
    expect(awaitsApproval(view({ requests: [permission] }), "ses_a")).toBe(true)
  })

  test("does not count a form as an approval decision", () => {
    expect(awaitsApproval(view({ requests: [form] }), "ses_a")).toBe(false)
  })

  test("badges the open family's root and the item's member Session with its review count", () => {
    const items = readReviewItems({ data: ["ses_a", "ses_child"].map((sessionID, index) => ({ itemID: `rvw_${index}`, sessionID, rootSessionID: "ses_a", sessionTitle: "T", created: 1, reason: "free_text",
      kind: "subagent_question", origin: { questionID: "qst_1" }, payload: { type: "subagent_question", text: "?" } })) })!
    const loaded = view({ review: { status: "ready", items }, autonomy: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual" } })
    expect(sessionChips(session({}), loaded).map((chip) => chip.label)).toEqual(["review 2", "Approval: Always Ask", "Sandboxed"])
    expect(sessionChips(session({ id: "ses_child" }), loaded)[0]).toEqual({ label: "review 1", tone: "attention" })
    expect(sessionChips(session({ id: "ses_b" }), loaded).map((chip) => chip.label)).not.toContain("review 2")
    expect(sessionChips(session({}), { ...loaded, requests: [permission] })[0]?.label).toBe("Waiting for approval")
  })

  test("reports nothing for a session this client has not loaded", () => {
    expect(awaitsApproval(undefined, "ses_a")).toBe(false)
    expect(awaitsApproval(view({ id: "ses_other", requests: [permission] }), "ses_a")).toBe(false)
  })

  test("puts the pending approval first so compact session rows cannot hide it", () => {
    const chips = sessionChips(
      session({ running: true }),
      view({ requests: [permission], autonomy: { mode: "normal", permissions: "auto", guardrails: "auto", answers: "auto" } }),
    )
    expect(chips.map((chip) => chip.label)).toEqual(["Waiting for approval", "Running", "Approval: Auto", "Sandboxed"])
    expect(chips[0]?.tone).toBe("attention")
  })

  test("keeps the unloaded session's chips exactly as the device reported them", () => {
    const chips = sessionChips(session({ running: true }), undefined)
    expect(chips.map((chip) => chip.label)).toEqual(["Running"])
  })

  test("leads with a waiting chip for a Session the device reports waiting on a human", () => {
    const chips = sessionChips(session({ running: true, attention: true }), undefined)
    expect(chips.map((chip) => chip.label)).toEqual(["Waiting for you", "Running"])
    expect(chips[0]?.tone).toBe("attention")
  })

  test("shows a failure-only Session as Failed without a waiting dot or chip until it runs again", () => {
    const failed = session({ attention: false, failed: true })
    expect(sessionNeedsAttention(failed, undefined)).toBe(false)
    const chips = sessionChips(failed, undefined)
    expect(chips.map((chip) => chip.label)).toEqual(["Failed"])
    expect(chips[0]?.tone).toBe("neutral")
    expect(sessionChips(session({ attention: false, failed: false, running: true }), undefined).map((chip) => chip.label)).toEqual(["Running"])
  })

  test("shows a lost background result as a loss chip without a waiting dot, ahead of Running and behind a real wait", () => {
    const lost = session({ attention: false, lost: true })
    expect(sessionNeedsAttention(lost, undefined)).toBe(false)
    expect(sessionNeedsAttention(session({ attention: true, lost: true }), undefined)).toBe(false)
    const chips = sessionChips(lost, undefined)
    expect(chips.map((chip) => chip.label)).toEqual(["Background result lost"])
    expect(chips[0]?.tone).toBe("attention")
    expect(sessionChips(session({ lost: true, running: true }), undefined).map((chip) => chip.label)).toEqual(["Background result lost", "Running"])
    expect(sessionChips(lost, view({ requests: [form] })).map((chip) => chip.label)).toEqual(["Waiting for you", "Background result lost"])
    expect(sessionChips(session({ failed: true }), undefined).map((chip) => chip.label)).toEqual(["Failed"])
  })

  test("reads the lost subset of a session.status body and treats it as absent when omitted", () => {
    const body = { running: [], attention: ["ses_a", "ses_b"], lost: ["ses_b"] }
    expect(parseSessionStatus(body)?.lost).toEqual(new Set(["ses_b"]))
    expect(parseSessionStatus({ data: body })?.lost).toEqual(new Set(["ses_b"]))
    expect(parseSessionStatus({ running: [], attention: [] })?.lost).toEqual(new Set())
    expect(parseSessionStatus({ ...body, lost: ["nope"] })).toBeUndefined()
    expect(parseSessionStatus({ ...body, lost: "ses_b" })).toBeUndefined()
  })

  test("keeps the waiting dot and chip for a Session that also has a pending request", () => {
    const waiting = session({ attention: true, failed: false })
    expect(sessionNeedsAttention(waiting, undefined)).toBe(true)
    expect(sessionChips(waiting, undefined).map((chip) => chip.label)).toEqual(["Waiting for you"])
  })

  test("reads the failed subset of a session.status body and treats it as absent when omitted", () => {
    const body = { running: [], attention: ["ses_a", "ses_b"], failed: ["ses_b"] }
    expect(parseSessionStatus(body)?.failed).toEqual(new Set(["ses_b"]))
    expect(parseSessionStatus({ data: body })?.failed).toEqual(new Set(["ses_b"]))
    expect(parseSessionStatus({ running: [], attention: [] })?.failed).toEqual(new Set())
    expect(parseSessionStatus({ ...body, failed: ["nope"] })).toBeUndefined()
  })

  test("flags a loaded Session with an open question as needing attention", () => {
    expect(sessionNeedsAttention(session({}), view({ requests: [form] }))).toBe(true)
    expect(sessionChips(session({}), view({ requests: [form] })).map((chip) => chip.label)[0]).toBe("Waiting for you")
    expect(sessionNeedsAttention(session({}), view({ id: "ses_other", requests: [form] }))).toBe(false)
    expect(sessionNeedsAttention(session({ attention: false }), undefined)).toBe(false)
  })
})

describe("notification age", () => {
  const now = Date.UTC(2026, 8, 27, 12, 0, 0)
  test("counts minutes and hours, then falls back to the date", () => {
    expect(notificationAge(now - 20_000, now)).toBe("now")
    expect(notificationAge(now - 5 * 60_000, now)).toBe("5m")
    expect(notificationAge(now - 3 * 3_600_000, now)).toBe("3h")
    expect(notificationAge(now - 3 * 86_400_000, now)).toBe(new Date(now - 3 * 86_400_000).toLocaleDateString())
  })
})

describe("part identity", () => {
  test("keys a tool call by the call ID the device published", () => {
    const part: AssistantPart = { kind: "tool", callID: "call_read", name: "read", status: "completed", content: [] }
    expect(partKey(part)).toBe("tool:call_read")
  })

  test("keys text and reasoning by their ordinal without collision", () => {
    expect(partKey({ kind: "text", ordinal: 0, text: "hi" })).toBe("text:0")
    expect(partKey({ kind: "reasoning", ordinal: 0, text: "why" })).toBe("reasoning:0")
  })
})

describe("tool body expansion", () => {
  test("keeps untouched tool rows collapsed whether running or settled", () => {
    expect(toolPartExpanded({ touched: false, manual: false, status: "completed" })).toBe(false)
    expect(toolPartExpanded({ touched: false, manual: true, status: "running" })).toBe(false)
  })

  test("keeps the reader's explicit toggle across a status change", () => {
    expect(toolPartExpanded({ touched: true, manual: false, status: "completed" })).toBe(false)
    expect(toolPartExpanded({ touched: true, manual: true, status: "running" })).toBe(true)
  })
})

const shell = () => Bun.file(new URL("./shell.tsx", import.meta.url)).text()
const invite = () => Bun.file(new URL("./invite.tsx", import.meta.url)).text()
const declared = (sheet: Stylesheet, selector: string, wrapped = false): Declarations =>
  declarationsWhere(sheet, (rule) => (wrapped ? rule.conditions.length > 0 : rule.conditions.length === 0) && rule.header.split(",").map((part) => part.trim()).includes(selector))
const boundaryFree = (declarations: Declarations) => {
  expect(declarations.border === undefined || declarations.border === "0" || declarations.border === "none").toBe(true)
  expect(declarations["border-radius"] === undefined || declarations["border-radius"] === "0").toBe(true)
}

describe("tonal sidebar and phone navigation", () => {
  test("puts the Session list on the chrome plane behind a 3:1 pane separator and labels every activity destination", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".workspace__rail").background).toBe("var(--yc-plane-chrome)")
    expect(declared(css, ".workspace__rail")["border-inline-end"]).toBe("0")
    expect(declared(css, ".workspace__rail")["box-shadow"]).toBe("inset calc(var(--yc-border-width) * -1) 0 0 var(--yc-line-subtle)")
    expect(declared(css, ".workspace__rail-body > .pane")["border-block-start"]).toBeUndefined()
    const tablet = "@media (min-width: 768px)"
    const phone = "@media (max-width: 767px), (max-height: 599px) and (pointer: coarse)"
    expect(declared(css, ".app > .activity-bar")).toMatchObject({ "grid-area": "activity", display: "none" })
    expect(css.rules.some((rule) => rule.header.includes("status-bar"))).toBe(false)
    expect(declarationsWhere(css, (rule) => rule.header === ".app" && rule.conditions.includes(tablet))).toMatchObject({
      "grid-template-columns": "var(--yc-activity-w) minmax(0, 1fr)",
      "grid-template-rows": "auto minmax(0, 1fr)",
      "grid-template-areas": '"activity header" "activity workspace"',
    })
    expect(declarationsWhere(css, (rule) => rule.header === ".app > .activity-bar" && rule.conditions.includes(tablet))).toMatchObject({ display: "flex", "z-index": "var(--yc-z-header)" })
    expect(declarationsWhere(css, (rule) => rule.header.split(",").map((part) => part.trim()).includes(".app > .activity-bar") && rule.conditions.includes(phone)).display).toBe("none")
    expect(declared(css, ".session-row--active").background).toBe("var(--yc-plane-selected)")
    expect(declared(css, ".workspace__rail-navigation")["border-block-start"]).toBe("1px solid var(--yc-line-subtle)")
    const source = await shell()
    expect(source).not.toContain("function PrimaryNav")
    expect(source).toContain('<SharedActivityBar label="Remote workspace" items={activityItems()}')
    expect(source).not.toContain("SharedStatusBar")
    expect(source).not.toContain("remoteStatusEntries")
    expect(declarationsWhere(css, (rule) => rule.header === ".workspace__rail" && rule.conditions.includes(tablet))).toMatchObject({
      position: "fixed",
      "inset-inline-start": "var(--yc-activity-w)",
      "z-index": "var(--yc-z-nav)",
      "inline-size": "var(--yc-rail-w)",
      "box-shadow": "inset calc(var(--yc-border-width) * -1) 0 0 var(--yc-line-subtle), var(--yc-elevation-float)",
    })
    expect(declarationsWhere(css, (rule) => rule.header === ".app--rail-collapsed .workspace__rail" && rule.conditions.includes(tablet))).toMatchObject({
      "pointer-events": "none",
    })
    expect(declarationsWhere(css, (rule) => rule.header === ':root[data-motion="on"] .app--rail-collapsed .workspace__rail' && rule.conditions.includes(tablet))).toMatchObject({
      opacity: "0",
    })
    expect(declarationsWhere(css, (rule) => rule.header === ':root:not([data-motion="on"]) .app--rail-collapsed .workspace__rail' && rule.conditions.includes(tablet))).toMatchObject({
      "content-visibility": "hidden",
    })
    expect(source).toContain('aria-label={railCollapsed() ? "Show session list" : "Hide session list"}')
    expect(source).toContain('aria-controls="session-rail"')
    expect(source).toContain("aria-expanded={!railCollapsed()}")
  })

  test("keeps five labeled phone targets with owned leading under the icon and a heavier active label", async () => {
    const css = await readStylesheet("remote.css")
    const item = declared(css, ".bottom-nav__item")
    expect(item["font-size"]).toBe("var(--yc-size-2xs)")
    expect(item["min-height"]).toBe("var(--yc-bottom-nav-h)")
    expect(declared(css, ".bottom-nav__label")["line-height"]).toBe("var(--yc-leading-2xs)")
    expect(declared(css, ".bottom-nav__item--active .bottom-nav__label")["font-weight"]).toBe("var(--yc-weight-bold)")
    expect(await shell()).toContain('<span class="bottom-nav__label" aria-hidden="true">{item.label}</span>')
  })

  test("restores the phone grid after desktop rules and makes coarse landscape navigation vertical", async () => {
    const css = await readStylesheet("remote.css")
    const phone = "@media (max-width: 767px), (max-height: 599px) and (pointer: coarse)"
    const landscape = "@media (max-height: 599px) and (pointer: coarse) and (orientation: landscape)"
    const at = (selector: string, condition: string) => declarationsWhere(css, (rule) => rule.header === selector && rule.conditions.includes(condition))
    expect(at(":root", phone)["--yc-phone-layout"]).toBe("1")
    expect(at(".app", phone)["grid-template-columns"]).toBe("minmax(0, 1fr)")
    expect(at(".app", phone)["grid-template-areas"]).toBe('"header" "workspace" "navigation"')
    expect(declarationsWhere(css, (rule) => rule.header.split(",").map((part) => part.trim()).includes(".workspace__rail") && rule.conditions.includes(phone)).display).toBe("none")
    expect(at(".bottom-nav", phone).display).toBe("grid")
    expect(css.rules.findIndex((rule) => rule.header === ".app" && rule.conditions.includes(phone))).toBeGreaterThan(css.rules.findIndex((rule) => rule.header === ".app" && rule.conditions.includes("@media (min-width: 768px)")))
    expect(at(".app", landscape)["grid-template-areas"]).toBe('"navigation header" "navigation workspace"')
    expect(at(".app", landscape)["grid-template-columns"]).toBe("var(--yc-activity-w) minmax(0, 1fr)")
    expect(at(".bottom-nav", landscape)["inline-size"]).toBe("var(--yc-activity-w)")
    expect(at(".bottom-nav__new", landscape).display).toBe("grid")
    expect(declared(css, ".bottom-nav__new").display).toBe("none")
    expect(declared(css, ".app[data-keyboard-open] > .bottom-nav").display).toBe("none")
    expect(await shell()).toContain('<Link to="/remote" class="bottom-nav__new" ariaLabel="New chat" data-tooltip="New chat" onClick={props.onNavigate}><Icon name="plus" /></Link>')
  })

  test("keeps translucent portrait navigation legible and provides all opaque fallbacks", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".bottom-nav").background).toBe("var(--yc-plane-chrome)")
    expect(declared(css, ".bottom-nav")["border-block-start"]).toBeUndefined()
    expect(declared(css, ".bottom-nav")["box-shadow"]).toBe("inset 0 var(--yc-border-width) 0 var(--yc-line-subtle)")
    expect(declared(css, ".bottom-nav")["backdrop-filter"]).toBeUndefined()
    expect(declared(css, ".bottom-nav")["-webkit-backdrop-filter"]).toBeUndefined()
    const support = "@supports (backdrop-filter: blur(1px)) or (-webkit-backdrop-filter: blur(1px))"
    const enhanced = declarationsWhere(css, (rule) => rule.header === ".bottom-nav" && rule.conditions.includes(support))
    expect(enhanced).toMatchObject({
      background: "color-mix(in srgb, var(--yc-plane-chrome) 94%, transparent)",
      "backdrop-filter": "blur(12px)",
      "-webkit-backdrop-filter": "blur(12px)",
    })
    expect(css.rules.some((rule) => rule.header === ".bottom-nav" && rule.conditions.includes("@supports not (backdrop-filter: blur(1px))"))).toBe(false)
    for (const condition of ["@media (prefers-reduced-transparency: reduce)", "@media (forced-colors: active)"]) {
      const fallback = declarationsWhere(css, (rule) => rule.header === ".bottom-nav" && rule.conditions.includes(condition))
      expect(fallback.background).toBe("var(--yc-plane-chrome)")
      expect(fallback["backdrop-filter"]).toBe("none")
      expect(fallback["-webkit-backdrop-filter"]).toBe("none")
      expect(css.rules.findIndex((rule) => rule.header === ".bottom-nav" && rule.conditions.includes(condition))).toBeGreaterThan(css.rules.findIndex((rule) => rule.header === ".bottom-nav" && rule.conditions.includes(support)))
    }
  })

  test("retains distinct header borders and the existing focus and toast handoffs", async () => {
    const css = await readStylesheet("remote.css")
    for (const [selector, background] of [[".app > .app-header", "var(--yc-plane-canvas)"], [".workspace__topbar", "var(--yc-plane-canvas)"]] as const) {
      expect(declared(css, selector).background).toBe(background)
    }
    expect(declared(css, ".app > .app-header")["border-block-end"]).toBeUndefined()
    expect(declared(css, ".workspace__topbar")["border-block-end"]).toBe("1px solid var(--yc-line-subtle)")
    const source = await shell()
    expect(source).toContain('<header class="app-header" data-toast-clearance>')
    expect(source).toContain(".workspace__topbar:not([inert]) .conversation-breadcrumb")
    expect(source).toContain("focusAfterSelection")
    expect(declared(css, ".workspace__rail")["overflow-anchor"]).toBe("none")
    expect(declared(css, ".workspace__scroll")["overflow-anchor"]).toBe("none")
  })

  test("keeps the Team count in the mono metadata role", async () => {
    const count = declared(await readStylesheet("remote.css"), ".app-header__team-count")
    expect(count["font-family"]).toBe("var(--yc-font-mono)")
    expect(count["font-variant-numeric"]).toBe("tabular-nums")
  })
})

describe("tonal status strips", () => {
  test("presents notice and consent strips without rules or inline bars", async () => {
    const [css, shared] = await Promise.all([readStylesheet("remote.css"), readStylesheet("base.css")])
    for (const strip of [declared(css, ".telemetry-consent"), declared(shared, ".notice-strip")]) {
      expect(strip["border-radius"]).toBe("var(--yc-radius-card)")
      expect(strip["border-inline-start"]).toBeUndefined()
      expect(strip["border-block-end"]).toBeUndefined()
    }
    expect(declared(shared, ".notice-strip").background).toBe("var(--yc-plane-raised)")
    expect(declared(shared, ".notice-strip--warning").background).toBe("var(--yc-amber-tonal)")
  })

  test("leaves notice and empty planes to the shared stylesheet without re-adding a boundary", async () => {
    const css = await readStylesheet("remote.css")
    const local = css.rules.filter((rule) => rule.header.split(",").some((part) => /\.(notice-strip|empty)(?![\w-])/.test(part)))
    for (const rule of local) {
      const boundary = Object.keys(rule.declarations).filter((property) => /^(border|background|box-shadow)/.test(property))
      expect({ header: rule.header, boundary }).toEqual({ header: rule.header, boundary: [] })
    }
  })

  test("keeps the strip text and actions", async () => {
    const source = await shell()
    expect(source).toContain("Help improve YCoding")
    expect(source).toContain("onClick={() => void remote.store.setTelemetryConsent(true)}")
    expect(source).toContain("Open settings")
  })
})

describe("W89 flat sign-in and invitation column", () => {
  test("lifts the top bar out of the panel and keeps the single-line access key field", async () => {
    const [source, invitePage] = await Promise.all([shell(), invite()])
    const screen = source.slice(source.indexOf("function SignInScreen"), source.indexOf("const noSessionTitle"))
    expect(screen.indexOf('class="sign-in__bar"')).toBeGreaterThan(-1)
    expect(screen.indexOf('class="sign-in__bar"')).toBeLessThan(screen.indexOf('class="sign-in__panel"'))
    expect(screen.slice(screen.indexOf('class="sign-in__panel"'))).not.toContain("sign-in__bar")
    expect(screen).toContain('class="sign-in__or"')
    expect(screen).toContain('id="remote-access-key"')
    expect(screen).toContain('autocapitalize="characters"')
    expect(screen).not.toContain("<textarea")
    expect(invitePage.indexOf('class="sign-in__bar"')).toBeLessThan(invitePage.indexOf('class="sign-in__panel"'))
    expect(invitePage).toContain("Accept to create your remote account and its access key.")
  })

  test("draws no panel boundary and shows errors as rounded tonal notes with an icon", async () => {
    const css = await readStylesheet("remote.css")
    const panel = declared(css, ".sign-in__panel")
    boundaryFree(panel)
    expect(panel.background).toBeUndefined()
    expect(panel["inline-size"]).toContain("420px")
    expect(declared(css, ".sign-in__bar")["border-block-end"]).toBeUndefined()
    const error = declared(css, ".sign-in__error")
    expect(error["border-radius"]).toBe("var(--yc-radius-card)")
    expect(error["border-inline-start"]).toBeUndefined()
    expect(error.background).toBe("var(--yc-coral-tonal)")
    expect(await invite()).toContain('<Icon name="alert" size={16} />')
  })
})

describe("open Sessions rows", () => {
  test("draws the Sessions table without enclosing frames or row rules", async () => {
    const css = await readStylesheet("remote.css")
    boundaryFree(declared(css, ".sessions-results"))
    expect(declared(css, ".sessions-table__row").background).toBe("transparent")
    const head = declared(css, ".sessions-table__head")
    expect(head.background).toBe("transparent")
    expect(head["border-block-end"]).toBeUndefined()
    expect(declared(css, ".sessions-table__row")["border-block-end"]).toBeUndefined()
    expect(declared(css, ".sessions-table__row")["border-radius"]).toBe("var(--yc-radius-card)")
    expect(declared(css, ".session-row--active").background).toBe("var(--yc-plane-selected)")
    expect(declared(css, ".session-row--active")["border-radius"]).toBe("var(--yc-radius-control)")
  })

  test("keeps windowed rows keyed and measured so they grow with their content", async () => {
    const source = await shell()
    expect(source).toContain("createRowVirtualizer")
    expect(source).toContain("ref={props.measure}")
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".sessions-table__row")["min-block-size"] ?? "").not.toMatch(/^\d+px$/)
    expect(declared(css, ".sessions-table__row").height).toBeUndefined()
  })

  test("shows status filters as tonal segmented pills", async () => {
    const css = await readStylesheet("remote.css")
    const option = declared(css, ".session-filters__option")
    expect(option["border-radius"]).toBe("var(--yc-radius-pill)")
    expect(option["border-block-end"]).toBeUndefined()
    const active = declared(css, ".session-filters__option--active")
    expect(active["border-block-end-color"]).toBeUndefined()
    expect(active.background).toBe("var(--yc-green-tonal)")
  })
})

describe("Ledger rail, conversation header and companion wiring", () => {
  test("renders measured wrapping rail rows without pins or a meta line while the Sessions table keeps pins", async () => {
    const source = await shell()
    const row = source.slice(source.indexOf("function SessionRow("), source.indexOf("function SessionSummaryRow("))
    expect(row).not.toContain("SessionPin")
    expect(row).not.toContain("session-row__meta")
    expect(row).toContain('<span class="session-row__state" aria-hidden="true">Waiting</span>')
    const summary = source.slice(source.indexOf("function SessionSummaryRow("), source.indexOf("function DeviceEmptyState("))
    expect(summary).toContain("<SessionPin session={props.session} disabled={props.readOnly} />")
    const rail = source.slice(source.indexOf("function SessionRailList("), source.indexOf("function SessionTableRows("))
    expect(rail).toContain("estimate: () => 36")
    expect(rail).toContain("groupRailSessions(props.sessions, remote.state().view, props.project, remote.state().activeDeviceID)")
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".session-row")).toMatchObject({ "min-block-size": "var(--yc-control-h-dense)", border: "1px solid transparent", "border-radius": "var(--yc-radius-control)" })
    expect(declared(css, ".session-row")["block-size"]).toBeUndefined()
    expect(declared(css, ".session-row__name")).toMatchObject({ "white-space": "normal", "overflow-wrap": "anywhere" })
    expect(rail).not.toContain("typicalSize: true")
    expect(declared(css, ".session-row--active")).toMatchObject({ color: "var(--yc-ink)", "border-color": "transparent" })
    expect(declared(css, ".session-row__state").color).toBe("var(--yc-amber-ink)")
    expect(declared(css, ".session-row__signal-mark")).toMatchObject({ "inline-size": "6px", "block-size": "6px", background: "var(--yc-ink-tertiary)" })
  })

  test("drops the rail workspace block, summary line, loaded-count footer and machine footer", async () => {
    const source = await shell()
    const panel = source.slice(source.indexOf("function SessionPanel("), source.indexOf("function SessionRailList("))
    for (const removed of ["pane__head--sessions", "session-panel__workspace", "session-panel__summary", "loaded from", "visually-hidden\">Filter sessions"]) expect(panel).not.toContain(removed)
    expect(panel).toContain('aria-label="Search sessions"')
    expect(panel).toContain('placeholder="Search sessions"')
    expect(panel).toContain('<span class="session-filters__count">')
    expect(source).not.toContain("machineName=")
    expect(source).not.toContain("machineAction=")
    expect(source).toContain('class="workspace__new-chat"')
    expect(source).not.toContain('title="YCoding home"><BrandMark compact /></Link>')
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".workspace__rail-head")).toMatchObject({ display: "flex", "align-items": "center", "justify-content": "space-between", "block-size": "var(--yc-header-public-h)", "padding-inline": "var(--yc-space-3)" })
    expect(declared(css, ".workspace__new-chat")).toMatchObject({ "min-block-size": "28px", "padding-inline": "10px", "border-radius": "var(--yc-radius-control)", border: "1px solid var(--yc-line-subtle)", background: "var(--yc-plane-hover)" })
    expect(declared(css, ".session-search .input")).toMatchObject({ "block-size": "var(--yc-space-8)", background: "var(--yc-plane-canvas)", border: "1px solid var(--yc-line-subtle)", "border-radius": "var(--yc-radius-card)" })
    expect(declared(css, ".session-panel .session-filters")["flex-wrap"]).toBe("wrap")
    expect(declared(css, ".session-panel .session-filters__option--active")).toMatchObject({ background: "var(--yc-plane-hover)", color: "var(--yc-ink)", "border-color": "var(--yc-line-field)" })
    expect(css.rules.some((rule) => rule.header.includes("workspace__rail-footer"))).toBe(false)
  })

  test("titles the conversation on one baseline without native tooltips and shows the view switch only in Office", async () => {
    const source = await shell()
    const header = source.slice(source.indexOf("<SharedConversationHeader"), source.indexOf("</SharedConversationHeader>"))
    expect(header.match(/\btitle=/g)).toEqual(["title="])
    expect(header).toContain("title={<strong>{activeSession()?.title ?? noSessionTitle}</strong>}")
    expect(header).not.toContain("subtitleTitle")
    expect(header).not.toContain("• ")
    expect(source.match(/<PresentationSwitch /g)).toEqual(["<PresentationSwitch "])
    expect(header).toContain('<Show when={!phoneLayout() && office.presentation() === "office"}><PresentationSwitch ')
    expect(source).toContain('<Link to="/remote/sessions" class="conversation-back button button--ghost button--icon" ariaLabel="Back to Sessions"><Icon name="arrow-left" /></Link>')
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".workspace__topbar")["min-block-size"]).toBe("56px")
    expect(declared(css, ".workspace__topbar .conversation-back").display).toBe("none")
    expect(declarationsWhere(css, (rule) => rule.header === ".workspace__topbar .conversation-back" && rule.conditions.includes("@media (max-width: 767px), (max-height: 599px) and (pointer: coarse)")).display).toBe("inline-flex")
    expect(declared(css, ".conversation-breadcrumb__project").font).toBe("var(--yc-size-2xs)/var(--yc-leading-2xs) var(--yc-font-mono)")
  })

  test("wires Usage, Compact and transcript messages into the context panel instead of separate buttons", async () => {
    const source = await shell()
    const companion = source.slice(source.indexOf("const teamContent = () =>"), source.indexOf("const teamPanel = () =>"))
    expect(companion).toContain("onCompact={() => void remote.store.compactSession()}")
    expect(companion).toContain("if (deviceID) openUsage(deviceID); else void navigate({ to: \"/remote/usage\" })")
    expect(companion).toContain("transcriptContextMessages(state().view!.messages)")
    expect(companion).toContain("stepDiagnostics={contextWindow()?.stepDiagnostics}")
    expect(companion).not.toContain("contextActions=")
    expect(companion).toContain('class="companion__close" aria-label="Close Session companion"')
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".team-control__panel")["border-inline-start"]).toBe("1px solid var(--yc-line-subtle)")
  })
})

describe("W90 new-session outcome strip", () => {
  test("states failed or unknown creation on a rounded semantic plane", async () => {
    const css = await readStylesheet("remote.css")
    const outcome = declared(css, ".new-session__outcome")
    expect(outcome["border-radius"]).toBe("var(--yc-radius-card)")
    expect(outcome["border-inline-start"]).toBeUndefined()
    expect(declared(css, '.new-session__outcome[role="alert"]').background).toBe("var(--yc-coral-tonal)")
    expect(declared(css, ".new-session__outcome.new-session__outcome--unknown[role=\"alert\"]").background).toBe("var(--yc-amber-tonal)")
  })
})

describe("W83 flat request forms", () => {
  test("draws question choices as borderless rounded tonal options", async () => {
    const css = await readStylesheet("remote.css")
    const option = declared(css, ".question__option")
    expect(option.border).toBe("0")
    expect(option["border-radius"]).toBe("var(--yc-radius-card)")
    expect(option["border-block-end"]).toBeUndefined()
    expect(option["min-block-size"]).toBe("var(--yc-hit-min)")
    expect(declared(css, ".question__option + .question__option")["margin-block-start"]).toBeUndefined()
    expect(declared(css, ".question__option:first-of-type")["border-start-start-radius"]).toBeUndefined()
    expect(declared(css, ".question__option:last-of-type")["border-end-end-radius"]).toBeUndefined()
    const checked = declared(css, ".question__option:has(input:checked)")
    expect(checked.background).toBe("var(--yc-green-tonal)")
    expect(checked["box-shadow"]).toBeUndefined()
    expect(checked["border-inline-start-color"]).toBeUndefined()
    expect(checked.color).toBe("var(--yc-ink)")
    for (const selector of ['.question__option input[type="radio"]', '.question__option input[type="checkbox"]']) {
      expect(declared(css, selector)).toMatchObject({ appearance: "none", "-webkit-appearance": "none" })
    }
    expect(declared(css, ".question__option input")).toMatchObject({ position: "absolute", "clip-path": "inset(50%)" })
    expect(declared(css, ".request__fields")).toMatchObject({ display: "grid", "grid-template-columns": "max-content minmax(0, 1fr)" })
    expect(declared(css, ".decision-dock__collapsed")["border-radius"]).toBe("var(--yc-radius-card)")
  })

  test("separates questions with whitespace and keeps the field boundary and 44px target", async () => {
    const css = await readStylesheet("remote.css")
    boundaryFree(declared(css, ".question"))
    boundaryFree(declared(css, ".fieldset"))
    expect(declared(css, ".question + .question")["border-block-start"]).toBeUndefined()
    const field = declared(css, ".question__custom input")
    expect(field.border).toBe("var(--yc-border-width) solid var(--yc-line-field)")
    expect(field["min-block-size"]).toBe("var(--yc-control-h)")
  })

  test("draws decision grades as tonal rows and keeps no hard-review treatment", async () => {
    const css = await readStylesheet("remote.css")
    const grade = declared(css, ".decision-grades li")
    expect(grade.border).toBe("0")
    expect(grade["border-radius"]).toBe("var(--yc-radius-card)")
    expect(grade["border-block-end"]).toBeUndefined()
    expect(declared(css, '.decision-grades li[data-selected="true"]').background).toBe("var(--yc-green-tonal)")
    expect(css.rules.filter((rule) => rule.header.includes("request--hard"))).toEqual([])
  })
})

describe("Ledger accents and floating request cards", () => {
  test("raises pending request cards as one bounded layer with an open answer row", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".request")).toMatchObject({
      border: "var(--yc-border-width) solid var(--yc-line-subtle)",
      "border-radius": "var(--yc-radius-card)",
      background: "var(--yc-plane-raised)",
      "box-shadow": "none",
    })
    expect(declared(css, ".request__actions").background).toBeUndefined()
    expect(declared(css, ".request__badge")).toMatchObject({ border: "0", background: "var(--yc-plane-raised)" })
  })

  test("keeps companion header pills neutral and filters in the sans face", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".companion__pill")).toMatchObject({ background: "var(--yc-plane-hover)", color: "var(--yc-ink-secondary)", "min-block-size": "var(--yc-space-6)", "padding-inline": "var(--yc-space-1)", border: "0" })
    expect(declared(css, ".companion__close")).toMatchObject({ "inline-size": "28px", "block-size": "28px", background: "transparent" })
    expect(declared(css, ".session-filters__option")["font-family"]).toBe("var(--yc-font-sans)")
    for (const selector of [".settings__head > svg", ".telemetry-consent > svg"]) expect(declared(css, selector).color).toBe("var(--yc-ink-secondary)")
  })
})

describe("tonal Sessions status labels", () => {
  test("shows status words inside soft pills without changing shared chip behavior", async () => {
    const css = await readStylesheet("remote.css")
    for (const selector of [".sessions-table__status .chip"]) {
      const chip = declared(css, selector)
      expect(chip.border).toBe("0")
      expect(chip["border-radius"]).toBe("var(--yc-radius-pill)")
      expect(chip.background).toBe("var(--yc-plane-raised)")
      expect(chip.padding).toBe("var(--yc-space-1) var(--yc-space-2)")
      expect(chip["font-weight"]).toBe("var(--yc-weight-semibold)")
    }
    const shared = await Bun.file(new URL("../../styles/base.css", import.meta.url)).text()
    expect(shared).toContain("border-radius: var(--yc-radius-pill);")
  })

  test("keeps the status label non-interactive so no boundary is owed", async () => {
    const chip = await Bun.file(new URL("../../ui/chip.tsx", import.meta.url)).text()
    expect(chip).toContain("<span class={`chip${tone()}`}>")
    expect(chip).not.toContain("<button")
  })
})

describe("borderless remote component planes", () => {
  test("keeps carousel cells, notification rows and Office chrome free of spreadsheet rules", async () => {
    for (const [file, selectors] of [
      ["running-sessions.css", [".running-sessions__list", ".running-sessions__list li", ".running-sessions__item"]],
      ["notifications.css", [".yc-notification", ".yc-notification-panel__head", ".yc-notification-panel__foot"]],
      ["dots-connection.css", [".dots-connection__facts > div"]],
      ["../office/office.css", [".office-roster", ".office-roster__list", ".office-roster__row", ".office-attention"]],
    ] as const) {
      const css = parseStylesheet(file, await Bun.file(new URL(file, import.meta.url)).text())
      for (const selector of selectors) {
        const plane = declared(css, selector)
        expect(plane["border-block"]).toBeUndefined()
        expect(plane["border-block-start"]).toBeUndefined()
        expect(plane["border-block-end"]).toBeUndefined()
        expect(plane["border-inline-start"]).toBeUndefined()
      }
      if (file === "running-sessions.css") {
        expect(declared(css, ".running-sessions__list").gap).toBe("var(--yc-space-3)")
        expect(declared(css, ".running-sessions__item").background).toBe("var(--yc-plane-raised)")
        expect(declared(css, ".running-sessions__item")["border-radius"]).toBe("var(--yc-radius-card)")
      }
    }
  })
})
