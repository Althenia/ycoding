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
  shouldShowPresentationSwitch,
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
    expect(newSessionSource).toContain("<MiniComposer phone={props.phone}")
    expect(newSessionSource).toContain('props.phone?.nav.showSheet("spaces")')
    expect(newSessionSource).toContain("sendDisabled={disabled()} sendDescription={display().sendBlockedReason}")
    expect(newSessionSource).toContain("required={repositoryRequired()}")
    expect(newSessionSource).toContain("describedBy={helperId}")
    expect(newSessionSource).toContain('badge={display().repositoryHighlight ? "Required" : undefined}')

    const composerCss = parseStylesheet("composer.css", await Bun.file(new URL("./composer.css", import.meta.url)).text())
    const slot = declarationsWhere(composerCss, (rule) => rule.header === ".new-session-composer__repository > :is(.mini-picker, .loading-placeholder--repository)")
    expect(slot.flex).toBe("0 1 18rem")
    const trigger = declarationsWhere(composerCss, (rule) => rule.header === ".new-session-composer__repository .mini-picker__trigger")
    expect(trigger).toMatchObject({ "border-radius": "var(--yc-radius-control)", border: "var(--yc-border-width) solid var(--yc-line-field)", background: "var(--yc-plane-recess)", color: "var(--yc-ink)" })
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

describe("Atelier top bar and switcher", () => {
  const topBar = async () => parseStylesheet("top-bar.css", await Bun.file(new URL("./top-bar.css", import.meta.url)).text())

  test("frames every route with one header row over the workspace and no navigation rail", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".app")).toMatchObject({ "grid-template-columns": "minmax(0, 1fr)", "grid-template-rows": "auto minmax(0, 1fr)", "grid-template-areas": '"header" "workspace"' })
    expect(css.rules.some((rule) => /workspace__rail|activity-bar|bottom-nav|rail-collapsed/.test(rule.header))).toBe(false)
    expect(css.rules.filter((rule) => rule.header === ".app" && rule.declarations["grid-template-columns"] !== undefined).map((rule) => rule.declarations["grid-template-columns"])).toEqual(["minmax(0, 1fr)"])
    const source = await shell()
    for (const removed of ["SharedActivityBar", "bottom-nav", "railCollapsed", "session-rail", "SharedConversationHeader"]) expect(source).not.toContain(removed)
  })

  test("lays one full-width top strip with the YCoding mark and wordmark, the switcher, the view switch and plain-text status", async () => {
    const css = await topBar()
    expect(declared(css, ".top-bar")).toMatchObject({ "block-size": "65px", "min-block-size": "65px", "border-block-end": "var(--yc-border-width) solid var(--yc-line-divider)" })
    expect(declared(css, ".top-bar")["border-radius"]).toBeUndefined()
    expect(declared(css, ".top-bar")["box-shadow"]).toBeUndefined()
    expect(declared(css, ".top-bar__brand")).toMatchObject({ color: "var(--yc-ink)", "font-size": "20px" })
    expect(declared(css, ".top-bar__brand").background).toBeUndefined()
    expect(declared(css, ".top-bar__mark")).toMatchObject({ "inline-size": "35px", "block-size": "35px" })
    expect(declared(css, ".atelier-tabs")).toMatchObject({ background: "var(--yc-plane-recess)", "border-radius": "12px", "inline-size": "339px", "block-size": "42px" })
    expect(declared(css, ".atelier-tabs__indicator")["border-radius"]).toBe("9px")
    expect(declared(css, ".atelier-tabs__tab")).toMatchObject({ background: "transparent" })
    expect(declared(css, ".atelier-tabs__tab")["text-transform"]).toBeUndefined()
    for (const selector of [".top-bar__activity", ".top-bar__mode"]) expect(declared(css, selector).background ?? "transparent").toBe("transparent")
    expect(declared(css, ".destinations__badge").background).toBeUndefined()
    const source = await shell()
    expect(source).toContain('<header class="app-header top-bar" data-toast-clearance>')
    expect(source).toContain('<img class="top-bar__mark" src="/brand/ycoding-mark.svg" alt="" width="20" height="20" /><span class="top-bar__wordmark">YCoding</span>')
    expect(source).not.toContain("◆</span>")
    expect(source).toContain('class="top-bar__switcher" aria-haspopup="dialog"')
    expect(source).toContain("focusAfterSelection")
    expect(source).toContain(".top-bar .top-bar__switcher")
    expect(source).toContain("<AtelierViewTabs value={atelier.view()} onChange={atelier.set} />")
  })

  test("moves Sessions and every workspace destination into the switcher sheet", async () => {
    const source = await shell()
    const sheet = source.slice(source.indexOf('class="overlay--slideover overlay--sessions-sheet"'), source.indexOf("</Modal>", source.indexOf('class="overlay--slideover overlay--sessions-sheet"')))
    expect(sheet).toContain("<SessionPanel ")
    expect(sheet).toContain('<SharedDestinations label="Workspace" items={destinations()}')
    expect(sheet).toContain("<NewSessionButton newChat labeled")
    const css = await topBar()
    expect(declared(css, ".destinations__item[aria-current=\"page\"]")).toMatchObject({ background: "var(--yc-accent-tonal)", color: "var(--yc-accent-ink)" })
  })

  test("keeps the phone top bar to the mark, the Session title and the status words", async () => {
    const css = await topBar()
    const phone = "@media (max-width: 767px)"
    const hidden = (selector: string) => declarationsWhere(css, (rule) => rule.header.split(",").map((part) => part.trim()).includes(selector) && rule.conditions.includes(phone)).display
    for (const selector of [".top-bar__repository", ".top-bar__separator"]) expect(hidden(selector)).toBe("none")
    expect(hidden(".top-bar__activity")).toBeUndefined()
    expect(declarationsWhere(css, (rule) => rule.header === ".top-bar__switcher" && rule.conditions.includes(phone)).flex).toBe("1 1 auto")
    expect(declarationsWhere(css, (rule) => rule.header.includes(".top-bar__switcher") && rule.conditions.includes("@media (pointer: coarse)"))["min-block-size"]).toBe("var(--yc-hit-min)")
  })
})

describe("tonal status strips", () => {
  test("offers to try again beside the reason when a Session list could not be read", async () => {
    const source = await shell()
    const notices = source.slice(source.indexOf("function Notices()"), source.indexOf("function RemoteConnection()"))
    expect(notices).toContain('<Show when={state().carouselStatus === "error"}>')
    expect(notices).toContain("onClick={remote.store.refreshSessions}>Try again</button>")
  })

  test("presents notice and consent strips without rules or inline bars", async () => {
    const [css, shared] = await Promise.all([readStylesheet("remote.css"), readStylesheet("base.css")])
    for (const strip of [declared(css, ".telemetry-consent"), declared(shared, ".notice-strip")]) {
      expect(strip["border-radius"]).toBe("var(--yc-radius-card)")
      expect(strip["border-inline-start"]).toBeUndefined()
      expect(strip["border-block-end"]).toBeUndefined()
    }
    expect(declared(shared, ".notice-strip").background).toBe("var(--yc-plane-recess)")
    expect(declared(shared, ".notice-strip--warning").background).toBe("var(--yc-warning-tonal)")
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

describe("flat sign-in and invitation column", () => {
  test("lifts the top bar out of the panel and keeps the single-line access key field", async () => {
    const [source, invitePage] = await Promise.all([shell(), invite()])
    const screen = source.slice(source.indexOf("function SignInScreen"), source.indexOf("const noSessionTitle"))
    const access = await Bun.file(new URL("./access-navigation.tsx", import.meta.url)).text()
    expect(access.indexOf('class="sign-in__bar"')).toBeGreaterThan(-1)
    expect(access.indexOf('class="sign-in__bar"')).toBeLessThan(access.indexOf("{props.children}"))
    expect(screen.indexOf("<AccessNavigation>")).toBeGreaterThan(-1)
    expect(screen.indexOf("<AccessNavigation>")).toBeLessThan(screen.indexOf('class="sign-in__panel"'))
    expect(screen.slice(screen.indexOf('class="sign-in__panel"'))).not.toContain("sign-in__bar")
    expect(screen).toContain('class="sign-in__or"')
    expect(screen).toContain('id="remote-access-key"')
    expect(screen).toContain('autocapitalize="characters"')
    expect(screen).not.toContain("<textarea")
    expect(invitePage.indexOf('class="sign-in__bar"')).toBeLessThan(invitePage.indexOf('class="sign-in__panel"'))
    expect(invitePage).toContain("Accept to create your remote account and its access key.")
  })

  test("sets the panel as one sheet on the desk with a serif title and shows errors as plain danger text with an icon", async () => {
    const css = await readStylesheet("remote.css")
    const panel = declared(css, ".sign-in__panel")
    expect(panel).toMatchObject({ background: "var(--yc-plane-sheet)", "border-radius": "var(--yc-radius-sheet)", "box-shadow": "var(--yc-elevation-sheet)" })
    expect(panel["inline-size"]).toContain("32rem")
    expect(declared(css, ".sign-in__title")["font-family"]).toBe("var(--yc-font-serif)")
    expect(declared(css, ".sign-in__kicker")).toMatchObject({ "text-transform": "uppercase", font: "var(--yc-weight-medium) var(--yc-size-2xs)/var(--yc-leading-2xs) var(--yc-font-mono)" })
    for (const page of [await shell(), await invite()]) expect(page).toContain('<main id="remote-main" class="sign-in desk">')
    expect(declared(css, ".sign-in__bar")["border-block-end"]).toBeUndefined()
    const error = declared(css, ".sign-in__error")
    expect(error["border-inline-start"]).toBeUndefined()
    expect(error.background).toBe("transparent")
    expect(error.color).toBe("var(--yc-danger-ink)")
    expect(await invite()).toContain('<Icon name="alert" size={16} />')
  })
})

describe("open Sessions rows", () => {
  test("draws the Sessions table without enclosing frames or row rules", async () => {
    const css = await readStylesheet("remote.css")
    boundaryFree(declared(css, ".sessions-results"))
    expect(declared(css, ".sessions-table__row").background).toBe("transparent")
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

  test("shows status filters as plain text with the active filter in bold cobalt (root DESIGN.md R16)", async () => {
    const css = await readStylesheet("remote.css")
    const option = declared(css, ".session-filters__option")
    expect(option).toMatchObject({ border: "0", background: "transparent" })
    expect(option["border-block-end"]).toBeUndefined()
    const active = declared(css, ".session-filters__option--active")
    expect(active["border-block-end-color"]).toBeUndefined()
    expect(active).toMatchObject({ background: "transparent", color: "var(--yc-accent-ink)", "font-weight": "var(--yc-weight-bold)" })
  })
})

describe("Ledger rail, conversation header and companion wiring", () => {
  test("renders measured wrapping rail rows without pins or a meta line while the Session library offers Manage and Open", async () => {
    const source = await shell()
    const row = source.slice(source.indexOf("function SessionRow("), source.indexOf("function SessionSummaryRow("))
    expect(row).not.toContain("SessionPin")
    expect(row).not.toContain("session-row__meta")
    expect(row).toContain('<span class="session-row__state" aria-hidden="true">Waiting</span>')
    const summary = source.slice(source.indexOf("function SessionSummaryRow("), source.indexOf("function DeviceEmptyState("))
    expect(summary).toContain("<SessionManageActions session={props.session} disabled={props.readOnly} manageOnly")
    expect(summary).toContain(">Open</button>")
    const rail = source.slice(source.indexOf("function SessionRailList("), source.indexOf("function SessionTableRows("))
    expect(rail).toContain("estimate: () => 36")
    expect(rail).toContain("groupRailSessions(props.sessions, remote.state().view, props.project, remote.state().activeDeviceID)")
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".session-row")).toMatchObject({ "min-block-size": "var(--yc-control-h-dense)", border: "1px solid transparent", "border-radius": "var(--yc-radius-control)" })
    expect(declared(css, ".session-row")["block-size"]).toBeUndefined()
    expect(declared(css, ".session-row__name")).toMatchObject({ "white-space": "normal", "overflow-wrap": "anywhere" })
    expect(rail).not.toContain("typicalSize: true")
    expect(declared(css, ".session-row--active")).toMatchObject({ color: "var(--yc-ink)", "border-color": "transparent" })
    expect(declared(css, ".session-row__state").color).toBe("var(--yc-warning-ink)")
    expect(declared(css, ".session-row__signal-mark")).toMatchObject({ "inline-size": "6px", "block-size": "6px", background: "var(--yc-ink-tertiary)" })
  })

  test("keeps the Session panel to search, status filters and rows without workspace, summary or machine footers", async () => {
    const source = await shell()
    const panel = source.slice(source.indexOf("function SessionPanel("), source.indexOf("function SessionRailList("))
    for (const removed of ["pane__head--sessions", "session-panel__workspace", "session-panel__summary", "loaded from", "visually-hidden\">Filter sessions"]) expect(panel).not.toContain(removed)
    expect(panel).toContain('aria-label="Search sessions"')
    expect(panel).toContain('placeholder="Search sessions"')
    expect(panel).toContain('<span class="session-filters__count">')
    expect(panel).not.toContain("machineName=")
    expect(panel).not.toContain("machineAction=")
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".session-panel .session-filters")["flex-wrap"]).toBe("wrap")
    expect(declared(css, ".session-panel .session-filters__option--active")).toMatchObject({ background: "transparent", color: "var(--yc-accent-ink)", "border-color": "transparent" })
  })

  test("titles the Session once in the switcher and shows the presentation switch only in Office", async () => {
    const source = await shell()
    const bar = source.slice(source.indexOf("function AtelierTopBar("), source.indexOf("function useNavigationAttention("))
    expect(bar).not.toMatch(/\btitle=/)
    expect(bar).toContain('<span class="top-bar__title">{props.switcher.title}</span>')
    expect(bar).toContain("aria-label={`${props.switcher.repository ? `${props.switcher.repository} / ` : \"\"}${props.switcher.title}. Open Sessions and workspace menu")
    expect(source.match(/<PresentationSwitch /g)).toEqual(["<PresentationSwitch "])
    expect(shouldShowPresentationSwitch({ sessionStatusShown: true, phoneLayout: false, presentation: "office", suitePageActive: false })).toBe(true)
    expect(shouldShowPresentationSwitch({ sessionStatusShown: true, phoneLayout: false, presentation: "conversation", suitePageActive: false })).toBe(false)
    expect(shouldShowPresentationSwitch({ sessionStatusShown: true, phoneLayout: true, presentation: "office", suitePageActive: false })).toBe(false)
    expect(shouldShowPresentationSwitch({ sessionStatusShown: false, phoneLayout: false, presentation: "office", suitePageActive: false })).toBe(false)
    expect(shouldShowPresentationSwitch({ sessionStatusShown: true, phoneLayout: false, presentation: "office", suitePageActive: true })).toBe(false)
    const css = parseStylesheet("top-bar.css", await Bun.file(new URL("./top-bar.css", import.meta.url)).text())
    expect(declared(css, ".top-bar__title")).toMatchObject({ overflow: "hidden", "text-overflow": "ellipsis" })
  })

  test("wires Usage, Compact and transcript messages into the context panel instead of separate buttons", async () => {
    const source = await shell()
    const companion = source.slice(source.indexOf("const teamContent = () =>"), source.indexOf("const teamPanel = () =>"))
    expect(companion).toContain("onCompact={() => void remote.store.compactSession()}")
    expect(companion).toContain("if (deviceID) openUsage(deviceID); else void navigate({ to: \"/remote/usage\" })")
    expect(companion).toContain("transcriptContextMessages(state().view!.messages)")
    expect(companion).toContain("stepDiagnostics={contextWindow()?.stepDiagnostics}")
    expect(companion).not.toContain("contextActions=")
    expect(companion).not.toContain('class="companion__close"')
    expect(source).toContain('<CompanionPanel title={dockScreen() ? dockTitles[dockScreen()!] : undefined} heading={companionHeading()} room={reader} open={teamOpen()} class={teamClass()} ref={(element) => { teamLayer = element }} onClose={dismissCompanion} onDockSide={(side) => { if (workspaceDisplay().side !== side) updateWorkspaceDisplay({ side }) }}>{teamContent()}</CompanionPanel>')
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".team-control__panel")["border-inline-start"]).toBe("1px solid var(--yc-line-subtle)")
  })
})

describe("new-session outcome strip", () => {
  test("states failed or unknown creation on a rounded semantic plane", async () => {
    const css = await readStylesheet("remote.css")
    const outcome = declared(css, ".new-session__outcome")
    expect(outcome["border-radius"]).toBe("var(--yc-radius-card)")
    expect(outcome["border-inline-start"]).toBeUndefined()
    expect(declared(css, '.new-session__outcome[role="alert"]').background).toBe("var(--yc-danger-tonal)")
    expect(declared(css, ".new-session__outcome.new-session__outcome--unknown[role=\"alert\"]").background).toBe("var(--yc-warning-tonal)")
  })
})

describe("flat request forms", () => {
  test("draws question choices as numbered rows with hairline dividers and a cobalt bar on the selected row", async () => {
    const css = await readStylesheet("remote.css")
    const option = declared(css, ".question__option")
    expect(option).toMatchObject({ border: "0", "border-radius": "0", "border-block-end": "var(--yc-border-width) solid var(--yc-line-divider)", "counter-increment": "question-option" })
    expect(declared(css, ".question")["counter-reset"]).toBe("question-option")
    expect(option["min-block-size"]).toBe("var(--yc-hit-min)")
    expect(declared(css, ".question__option + .question__option")["margin-block-start"]).toBeUndefined()
    expect(declared(css, ".question__option:first-of-type")["border-start-start-radius"]).toBeUndefined()
    expect(declared(css, ".question__option:last-of-type")["border-end-end-radius"]).toBeUndefined()
    const checked = declared(css, ".question__option:has(input:checked)")
    expect(checked.background).toBe("transparent")
    expect(checked["box-shadow"]).toBe("inset 2px 0 0 var(--yc-accent-graphic)")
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
    expect(declared(css, '.decision-grades li[data-selected="true"]').background).toBe("var(--yc-accent-tonal)")
    expect(css.rules.filter((rule) => rule.header.includes("request--hard"))).toEqual([])
  })
})

describe("Ledger accents and floating request cards", () => {
  test("raises a pending request as one gate sheet with an open answer row and a plain-text badge", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".request")).toMatchObject({
      border: "2px solid var(--yc-warning-graphic)",
      "border-radius": "var(--yc-radius-card)",
      background: "var(--yc-plane-sheet)",
      "box-shadow": "var(--yc-elevation-raised), var(--yc-elevation-gate-glow)",
    })
    expect(declared(css, ".request__actions").background).toBeUndefined()
    expect(declared(css, ".request__badge")).toMatchObject({ border: "0", background: "transparent" })
  })

  test("keeps companion header status as neutral plain text and filters in the sans face", async () => {
    const css = await readStylesheet("remote.css")
    expect(declared(css, ".companion__pill")).toMatchObject({ background: "transparent", color: "var(--yc-ink-secondary)", "min-block-size": "var(--yc-space-6)", padding: "0", border: "0" })
    expect(declared(css, ".session-filters__option")["font-family"]).toBe("var(--yc-font-sans)")
    expect(declared(css, ".settings__head > svg").color).toBe("var(--yc-ink-secondary)")
  })
})

describe("tonal Sessions status labels", () => {
  test("shows status words as bold coloured text and the shared chip as plain text (root DESIGN.md R16)", async () => {
    const css = await readStylesheet("remote.css")
    const chip = declared(css, ".sessions-table__status .chip")
    expect(chip["font-weight"]).toBe("var(--yc-weight-semibold)")
    for (const property of ["background", "border-radius", "padding"]) expect(chip[property]).toBeUndefined()
    const shared = await readStylesheet("base.css")
    expect(declared(shared, ".chip")).toMatchObject({ padding: "0", border: "0", background: "transparent" })
    expect(declared(shared, ".chip--success").color).toBe("var(--yc-success-ink)")
  })

  test("keeps the status label non-interactive so no boundary is owed", async () => {
    const chip = await Bun.file(new URL("../../ui/chip.tsx", import.meta.url)).text()
    expect(chip).toContain("<span class={`chip${tone()}`}>")
    expect(chip).not.toContain("<button")
  })
})

describe("borderless remote component planes", () => {
  test("Office uses sheet typography for its inspector and roster and leaves rows open", async () => {
    const css = parseStylesheet("office.css", await Bun.file(new URL("../office/office.css", import.meta.url)).text())
    for (const selector of [".office-entity-card h3", ".office-roster__title"]) {
      expect(declared(css, selector)["font-family"]).toBe("var(--yc-font-serif)")
    }
    expect(declared(css, ".office-roster__row")["border-radius"]).toBe("var(--yc-radius-control)")
  })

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
        if (selector === ".yc-notification-panel__head") expect(plane["border-block-end"]).toBe("var(--yc-border-width) solid var(--yc-line-divider)")
        if (selector !== ".yc-notification-panel__head") expect(plane["border-block-end"]).toBeUndefined()
        expect(plane["border-inline-start"]).toBeUndefined()
      }
      if (file === "running-sessions.css") {
        expect(declared(css, ".running-sessions__list").gap).toBe("var(--yc-space-3)")
        expect(declared(css, ".running-sessions__item").background).toBe("var(--yc-plane-sheet)")
        expect(declared(css, ".running-sessions__item")["border-radius"]).toBe("var(--yc-radius-card)")
      }
    }
  })
})
