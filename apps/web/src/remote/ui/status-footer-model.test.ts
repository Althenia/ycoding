import { describe, expect, test } from "bun:test"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { createSessionView, type PendingRequestView, type SessionAutonomyView, type SessionView } from "../projection"
import { footerIdentity, footerReadiness, footerStatus, processingGlowActive, sessionActivity, sessionCostText } from "./status-footer-model"
import type { TeamPanelData, TeamShell, TeamSubagent } from "./team-model"

const model = { id: "model-a", providerID: "provider-a" }
const permission: PendingRequestView = { kind: "permission", id: "per_1", action: "bash", resources: ["*"], askedAt: 1 }
const autonomy: SessionAutonomyView = { permissions: "manual", guardrails: "manual", answers: "manual", mode: "normal", execution: "sandboxed" }
const session = (patch: Partial<SessionView> = {}): SessionView => ({ ...createSessionView("ses_a"), ...patch })
const task = (id: string, state: TeamSubagent["state"]): TeamSubagent => ({ sessionID: id, parentID: "ses_a", description: id, state, revision: 1, updatedAt: 1 })
const shell = (id: string, status: TeamShell["status"]): TeamShell => ({ id, ownerID: "ses_a", command: "fixture", status, startedAt: 1 })
const team = (patch: Partial<TeamPanelData> = {}): TeamPanelData => ({
  rootID: "ses_a", status: "ready", tasks: [task("ses_run", "running"), task("ses_done", "completed")], pageLoading: false,
  shells: [shell("sh_run", "running"), shell("sh_a", "running"), shell("sh_done", "exited")], shellStatus: "ready",
  sideChats: [], sideChatStatus: "ready", sideChatLoading: false, ...patch,
})

describe("Session activity and the processing glow (root DESIGN.md R23, R24)", () => {
  test("a pending request reads waiting before running, then processing, failed, interrupted and idle", () => {
    expect(sessionActivity(undefined)).toBeUndefined()
    expect(sessionActivity(session({ status: "running", requests: [permission] }))).toEqual({ word: "waiting", tone: "danger" })
    expect(sessionActivity(session({ status: "running" }))).toEqual({ word: "processing", tone: "accent" })
    expect(sessionActivity(session({ status: "failed" }))).toEqual({ word: "failed", tone: "danger" })
    expect(sessionActivity(session({ status: "interrupted" }))).toEqual({ word: "interrupted", tone: "warning" })
    expect(sessionActivity(session())).toEqual({ word: "idle", tone: "success" })
  })

  test("the glow runs only while the Session runs with no pending request", () => {
    expect(processingGlowActive(session({ status: "running" }))).toBe(true)
    expect(processingGlowActive(session({ status: "running", requests: [permission] }))).toBe(false)
    for (const status of ["idle", "interrupted", "failed"] as const) expect(processingGlowActive(session({ status }))).toBe(false)
    expect(processingGlowActive(undefined)).toBe(false)
  })
})

describe("status footer items", () => {
  const counts = (patch: Partial<TeamPanelData>) => footerStatus(session(), team(patch)).tail.map(item => item.text)

  test("Atelier parity: the reported active count survives a one-row page and partial family shells", () => {
    const page = { total: 14, activeTotal: 7, next: "more", tasks: [task("ses_child", "running")] }
    const rows = [shell("one", "running"), shell("two", "exited")]
    expect(counts({ ...page, shells: rows })).toEqual(["subagents 7", "shells 1+"])
    expect(counts({ ...page, shells: rows, shellTruncated: false })).toEqual(["subagents 7", "shells 1"])
    expect(counts({ ...page, shells: [] })).toEqual(["subagents 7"])
    expect(counts({ ...page, shells: rows, shellTruncated: true })).toEqual(["subagents 7", "shells 1+"])
    expect(counts({ ...page, shells: rows, shellTruncated: true, shellRunningTruncated: false })).toEqual(["subagents 7", "shells 1"])
    expect(counts({ ...page, shells: rows, shellTruncated: true, shellRunningTruncated: true })).toEqual(["subagents 7", "shells 1+"])
    expect(counts({ ...page, activeTotal: undefined, shells: [] })).toEqual(["subagents 1+"])
    expect(counts({ ...page, activeTotal: undefined, next: undefined, tasks: [], shells: [] })).toEqual([])
  })

  test("unknown and truncated shells are not zero; explicit zero and fully loaded empty results are", () => {
    const empty = { activeTotal: 0, total: 0, tasks: [], shells: [] }
    for (const shellStatus of ["loading", "error", "unsupported"] as const) expect(counts({ ...empty, shellStatus })).toEqual(["subagents 0"])
    expect(counts({ ...empty, shellTruncated: true })).toEqual(["subagents 0"])
    expect(counts({ ...empty, shellTruncated: false })).toEqual(["subagents 0", "shells 0"])
    expect(counts({ ...empty, activeTotal: undefined, tasks: [task("a", "waiting"), task("b", "starting"), task("c", "completed")], total: 3 })).toEqual(["subagents 2", "shells 0"])
  })

  test("streaming and draft updates keep footer items mounted while actual meter and team changes publish", () => {
    const view = session({ autonomy, status: "running" })
    const family = team()
    const before = footerStatus(view, family)
    const streamed = footerStatus({ ...view, messages: [{ kind: "assistant", id: "a", created: 3, parts: [{ kind: "text", text: "More", ordinal: 0 }] }] }, family, undefined, before)
    expect(streamed).toBe(before)
    expect(footerStatus(view, family, undefined, streamed)).toBe(before)
    const next = footerStatus(view, team({ shells: [] }), undefined, streamed)
    expect(next.meters).toBe(before.meters)
    expect(next.tail[0]).toBe(before.tail[0])
    expect(next.tail.find((item) => item.key === "shells")?.text).toBe("shells 0")
    const updated = footerStatus({ ...view, model, contextWindow: { model, used: 1, limit: 2 } }, team({ shells: [] }), undefined, next)
    expect(updated.tail).toBe(next.tail)
    expect(updated.meters[0]?.text).toBe("ctx 50%")
  })

  test("identity lists agent, model, approval, execution and Goal off as plain-text items and omits what is unreported", () => {
    expect(footerIdentity(session({ autonomy }), { agent: "build", model: "Model A · high" })).toEqual([
      { key: "agent", text: "build", tone: "lead" },
      { key: "model", text: "Model A · high", tone: "label" },
      { key: "approval", text: "Approval: Always Ask", tone: "label" },
      { key: "execution", text: "Sandboxed", tone: "success" },
      { key: "goal", text: "Goal off", tone: "label" },
    ])
    expect(footerIdentity(session(), {})).toEqual([])
    expect(footerIdentity(undefined, { agent: "build" })).toEqual([{ key: "agent", text: "build", tone: "lead" }])
  })

  test("full access reads as a warning and an active Goal shows its iteration in the accent", () => {
    const goal = { text: "Ship", status: "active" as const, iteration: 3, noProgress: 0, maxNoProgress: 3 }
    const items = footerIdentity(session({ autonomy: { ...autonomy, execution: "full_access", goal } }), {})
    expect(items.find((item) => item.key === "execution")).toEqual({ key: "execution", text: "Full Access", tone: "warning" })
    expect(items.find((item) => item.key === "goal")).toEqual({ key: "goal", text: "Goal 3", tone: "accent" })
  })

  test("a missing cache ratio reads not reported, never zero, and a reported one is a whole percent", () => {
    const contextWindow = { model, used: 42_000, limit: 100_000 }
    const unreported = footerStatus(session({ model, contextWindow }), undefined)
    expect(unreported.meters).toEqual([
      { key: "context", text: "ctx 42%", tone: "success" },
    ])
    expect(unreported.meters.map((item) => item.text).join(" ")).not.toMatch(/cache 0%/)
    const silent = footerStatus(session({ model, contextWindow: { ...contextWindow, stepDiagnostics: { uncachedInput: 10, output: 5, reasoning: 0 } } }), undefined)
    expect(silent.meters.find((item) => item.key === "cache")).toEqual({ key: "cache", text: "cache not reported", tone: "label" })
    const reported = footerStatus(session({ model, contextWindow: { ...contextWindow, stepDiagnostics: { uncachedInput: 10, output: 5, reasoning: 0, hitRatio: 0.876 } } }), undefined)
    expect(reported.meters.find((item) => item.key === "cache")).toEqual({ key: "cache", text: "cache 88%", tone: "accent" })
    expect(footerStatus(undefined, undefined).meters).toEqual([])
  })

  test("subagents and shells count only running work and appear only when their reads are ready", () => {
    expect(footerStatus(session({ autonomy }), team()).tail).toEqual([
      { key: "defer", text: "defer off", tone: "label" },
      { key: "subagents", text: "subagents 1", tone: "label" },
      { key: "shells", text: "shells 2", tone: "label" },
    ])
    expect(footerStatus(session({ autonomy: { ...autonomy, defer: {} } }), team({ status: "loading", shellStatus: "error" })).tail).toEqual([{ key: "defer", text: "defer on", tone: "accent" }])
    expect(footerStatus(session(), undefined).tail).toEqual([])
  })
})

describe("Session cost (root DESIGN.md R6)", () => {
  const coverage = (pricedRequests: number, unpricedRequests: number) => ({ pricedRequests, unpricedRequests })
  test("a fully priced Session shows its total, including an explicit zero price", () => {
    expect(sessionCostText({ cost: 0.14, costCoverage: coverage(3, 0) })).toBe("$0.14")
    expect(sessionCostText({ cost: 0, costCoverage: coverage(2, 0) })).toBe("$0.00")
  })
  test("a partially priced Session shows its recorded subtotal, and names unpriced requests instead of $0.00", () => {
    expect(sessionCostText({ cost: 0.14, costCoverage: coverage(3, 1) })).toBe("$0.14 recorded")
    expect(sessionCostText({ costCoverage: coverage(0, 2) })).toBe("No prices for these 2 requests")
  })
  test("a failed refresh keeps the last confirmed amount with no stale marker beside or under it (W37)", () => {
    expect(sessionCostText({ cost: 0.14, costCoverage: coverage(3, 0) })).toBe("$0.14")
    expect(sessionCostText({ cost: 0.14, costCoverage: coverage(3, 1) })).toBe("$0.14 recorded")
  })
  test("missing usage or coverage, no requests, or a contradictory total hide the item instead of showing a bare $0.00", () => {
    expect(sessionCostText(undefined)).toBeUndefined()
    expect(sessionCostText({ cost: 0.14 })).toBeUndefined()
    expect(sessionCostText({ costCoverage: coverage(0, 0) })).toBeUndefined()
    expect(sessionCostText({ costCoverage: coverage(2, 0) })).toBeUndefined()
  })
})

describe("status footer stylesheet (root DESIGN.md R16, R23)", () => {
  test("every item is plain mono text with no chip fill, border or radius", async () => {
    const sheet = await readStylesheet("../remote/ui/status-footer.css")
    expect(declarationsWhere(sheet, (rule) => rule.header === ":is(.status-footer, .composer) .status-footer__item" && rule.conditions.length === 0)).toMatchObject({ padding: "0", border: "0", "border-radius": "0", background: "transparent", "white-space": "nowrap" })
    expect(sheet.rules.filter((rule) => rule.header.includes("status-footer__item[data-tone") && "background" in rule.declarations)).toEqual([])
  })

  test("narrow rows drop items from the tail but never the Team trigger, Commands or the context meter", async () => {
    const sheet = await readStylesheet("../remote/ui/status-footer.css")
    const dropped = sheet.rules.filter((rule) => rule.conditions.some((condition) => condition.startsWith("@container status-footer")) && rule.declarations.display === "none").map((rule) => rule.header).join(" ")
    for (const key of ["subagents", "shells", "defer", "goal", "approval", "execution", "cache", "usage"]) expect(dropped).toContain(`[data-key="${key}"]`)
    for (const key of ["team", "commands", "context", "agent", "model"]) expect(dropped).not.toContain(`[data-key="${key}"],`)
    expect(dropped).not.toMatch(/\.status-footer__item:is\([^)]*\[data-key="team"\]/)
  })
})

describe("footer readiness (V9)", () => {
  test("Ready while idle, Responding while the Session runs, and the failure word when it stopped abnormally", () => {
    expect(footerReadiness(session())).toEqual({ key: "readiness", text: "Ready", tone: "success" })
    expect(footerReadiness(session({ status: "running" }))).toEqual({ key: "readiness", text: "Responding", tone: "accent" })
    expect(footerReadiness(session({ status: "running", requests: [permission] }))).toEqual({ key: "readiness", text: "Waiting", tone: "danger" })
    expect(footerReadiness(session({ status: "failed" }))).toEqual({ key: "readiness", text: "Failed", tone: "danger" })
    expect(footerReadiness(session({ status: "interrupted" }))).toEqual({ key: "readiness", text: "Interrupted", tone: "warning" })
    expect(footerReadiness(undefined)).toBeUndefined()
  })

  test("the readiness word collapses to its dot at the compact fit tier so Commands stays on a 320px row", async () => {
    const sheet = await readStylesheet("../remote/ui/status-footer.css")
    const collapsed = declarationsWhere(sheet, (rule) => rule.header === ':is(.status-footer, .composer-toolbar__items)[data-fit~="compact"] .status-footer__item[data-key="readiness"]')
    expect(collapsed).toMatchObject({ "font-size": "0", gap: "0" })
  })
})

describe("Shortcuts entry accessible name (WCAG 2.5.3)", () => {
  test("the visible Shortcuts word leads the accessible name, and the command palette name, tooltip and keys stay on the same button", async () => {
    const source = await Bun.file(new URL("./status-footer.tsx", import.meta.url)).text()
    const button = source.match(/<button[^>]*data-key="commands"[\s\S]*?<\/button>/)?.[0] ?? ""
    expect(button).toContain('aria-label="Open command palette"')
    expect(button).toContain('data-tooltip="Command palette (Ctrl+K)"')
    expect(button).toContain('aria-keyshortcuts="Control+K Meta+K Control+P"')
    expect(button).toContain('aria-haspopup="dialog"')
    expect(button).toMatch(/id=\{commandsID\}/)
    expect(button).toMatch(/aria-labelledby=\{`\$\{commandsID\}-label \$\{commandsID\}`\}/)
    expect(button).toMatch(/<span id=\{`\$\{commandsID\}-label`\}>Shortcuts<\/span>/)
    expect(source.match(/<button[^>]*data-key="commands"/g)?.length).toBe(1)
  })
})
