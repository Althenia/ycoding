import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RunningExecution, TeamView } from "./team-view"
import { SwarmHierarchy } from "./swarm-board"
import type { SwarmMember, TeamPanelData } from "./team-model"

const data: TeamPanelData = {
  rootID: "ses_root", status: "ready", pageLoading: false, shellStatus: "ready", sideChats: [], sideChatStatus: "ready", sideChatLoading: false,
  tasks: [{ sessionID: "ses_live", parentID: "ses_root", description: "Live review", state: "running", revision: 1, updatedAt: 1, modelLabel: "Fixture model" }, { sessionID: "ses_wait", parentID: "ses_root", description: "Waiting review", state: "waiting", revision: 1, updatedAt: 1 }],
  shells: [{ id: "sh_live", ownerID: "ses_root", command: "fixture live", status: "running", startedAt: 1 }, { id: "sh_done", ownerID: "ses_root", command: "fixture done", status: "exited", startedAt: 1 }],
}

test("Running presents subagents and shells separately without waiting or completed history", () => {
  const html = renderToString(() => <RunningExecution data={() => data} onOpen={() => {}} />)
  expect(html).toContain('aria-label="Running subagents"')
  expect(html).toContain('aria-label="Running shells"')
  expect(html).toContain('aria-label="Open Live review"')
  expect(html).toContain("fixture live")
  expect(html).not.toContain("Waiting review")
  expect(html).not.toContain("fixture done")
})

test("Running qualifies incomplete reads and never reports unavailable activity as empty", () => {
  const html = renderToString(() => <RunningExecution data={() => ({ ...data, tasks: [], shells: [], status: "loading", shellStatus: "error" })} onOpen={() => {}} />)
  expect(html).toContain("Subagents are loading.")
  expect(html).toContain("Running shells are unavailable.")
  expect(html).not.toContain("No running")
})

const members: readonly SwarmMember[] = [
  { id: "ses_master", role: "master", title: "Main", state: "running" },
  { id: "ses_member", parentID: "ses_master", role: "member", title: "Builder", state: "running" },
  { id: "ses_waiting", parentID: "ses_master", role: "member", title: "Reviewer", state: "waiting" },
  { id: "ses_idle", parentID: "ses_master", role: "member", title: "Archivist", state: "idle" },
  { id: "ses_sub", parentID: "ses_member", role: "subagent", title: "Tester", state: "running" },
  { id: "ses_failed", parentID: "ses_member", role: "subagent", title: "Linter", state: "failed" },
]
const hierarchy = (blocked: Parameters<typeof SwarmHierarchy>[0]["blocked"] = undefined) => renderToString(() => <SwarmHierarchy members={() => members} blocked={blocked} onOpenSession={() => {}} />)
const state = (html: string, id: string) => new RegExp(`data-session-id="${id}" data-state="([a-z]+)"`).exec(html)?.[1]

test("Swarm execution nests Master, member and subagent from recorded parents", () => {
  const html = hierarchy()
  const at = (id: string) => html.indexOf(`data-session-id="${id}"`)
  expect(at("ses_master")).toBeLessThan(at("ses_member"))
  expect(at("ses_member")).toBeLessThan(at("ses_sub"))
  expect(html).toMatch(/data-session-id="ses_member"[^>]*>.*<ul>.*data-session-id="ses_sub"/)
  expect(html).toContain("Master · main agent")
  expect(html).toContain("Open session Tester")
})

test("Swarm execution shows running, waiting, idle and failed sessions at once with one live summary", () => {
  const html = hierarchy()
  expect(["ses_master", "ses_member", "ses_waiting", "ses_idle", "ses_sub", "ses_failed"].map((id) => state(html, id))).toEqual(["running", "running", "waiting", "idle", "running", "failed"])
  expect(html).toContain("3 running · 1 waiting · 1 idle · 1 failed")
})

test("Swarm execution renders a blocked subagent with its reason, no open action and no running count", () => {
  const html = hierarchy(() => [{ id: "req_blocked", parentID: "ses_waiting", title: "Security review", agent: "reviewer", reason: "Model is unavailable for this Project" }])
  expect(state(html, "req_blocked")).toBe("blocked")
  expect(html).toContain("Blocked: Model is unavailable for this Project")
  expect(html).toContain("Requested subagent")
  expect(html).not.toContain("Open session Security review")
  expect(html).toContain("3 running · 1 waiting · 1 idle · 1 failed · 1 blocked")
  expect(html.indexOf('data-session-id="ses_waiting"')).toBeLessThan(html.indexOf('data-session-id="req_blocked"'))
})

test("Swarm execution reports an empty hierarchy instead of an empty list", () => {
  expect(renderToString(() => <SwarmHierarchy members={() => []} onOpenSession={() => {}} />)).toContain("No participants reported.")
})

const noop = async () => ({ status: "ok" as const })
const team = (swarm?: () => { readonly members: readonly SwarmMember[]; readonly blocked: readonly []; readonly feed: readonly [] }) => renderToString(() => <TeamView data={() => data} currentSessionID="ses_root" now={() => 1} sheet={false}
  onClose={() => {}} onOpen={() => {}} onCancel={noop} onAnswer={noop} onPin={noop} onContinueRecovery={noop} onLoadOlder={async () => {}} onViewShell={async () => ({ text: "", cursor: 0, size: 0, truncated: false })}
  onKillShell={noop} onOpenSideChat={() => {}} onCreateSideChat={async () => ({ status: "ok", sessionID: "ses_btw" })} onLoadOlderSideChats={async () => {}} swarm={swarm} />)

test("Team adds the Swarm monitor tab only when pushed swarm activity is reported", () => {
  expect(team()).not.toContain('data-tab="swarm"')
  const html = team(() => ({ members, blocked: [], feed: [] }))
  expect(html).toContain('data-tab="swarm"')
  expect(html).toContain('aria-label="Swarm monitor"')
  expect(html).toContain("3 active · 1 waiting · 0 blocked")
})
