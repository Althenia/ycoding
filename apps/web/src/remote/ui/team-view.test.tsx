import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RunningExecution, TeamView, shellStatusLabel, recordKillOutcome } from "./team-view"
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

test("Ledger: Team tabs read as underlined text and Team actions never take the pill shape", async () => {
  const css = await Bun.file(new URL("team-view.css", import.meta.url)).text()
  const tab = css.match(/\n\.team-view__tabs button \{[^}]*\}/)?.[0] ?? ""
  expect(tab).toContain("border-radius: var(--yc-radius-control)")
  expect(tab).toContain("background: transparent")
  const selected = css.match(/\n\.team-view__tabs button\[aria-selected="true"\] \{[^}]*\}/)?.[0] ?? ""
  expect(selected).toContain("box-shadow: inset 0 -1.5px 0 var(--yc-accent-graphic)")
  expect(selected).toContain("color: var(--yc-ink)")
  expect(selected).not.toContain("background")
  const count = css.match(/\n\.team-view__heading span \{[^}]*\}/)?.[0] ?? ""
  expect(count).not.toMatch(/background|border-radius/)
})

test("Atelier gap: Expanded Team uses open rows with a separate selected-child marker", async () => {
  const css = await Bun.file(new URL("team-view.css", import.meta.url)).text()
  expect(css).toMatch(/\.team-overview__heading h2 \{[^}]*var\(--yc-font-serif\)/)
  for (const selector of ["master", "child", "blocker"]) {
    const row = css.match(new RegExp(`\\n\\.team-overview__${selector} \\{[^}]*\\}`))?.[0] ?? ""
    expect(row).not.toBe("")
    expect(row).not.toMatch(/background|box-shadow|border-radius/)
  }
  expect(css).toMatch(/\.team-overview__child \+ \.team-overview__child \{[^}]*var\(--yc-line-divider\)/)
  expect(css).toMatch(/\.team-overview__child\[data-selected="true"\] \{[^}]*inset[^}]*var\(--yc-accent-graphic\)/)
})

test("a task with no reported usage shows one line instead of label and dash pairs and its meta drops an unknown time (W57)", () => {
  const html = team()
  expect(html).toContain("Usage not received yet")
  expect(html.match(/class="team-view__usage-cell"/g)?.length).toBe(4 * (html.match(/class="team-view__usage-well"/g)?.length ?? 0))
  expect(html).toContain('<div class="team-view__usage-well" data-empty="true">')
  expect(html).toContain('<p class="team-view__meta">Fixture model</p>')
  expect(html).not.toContain("<dd>—")
  expect(html).not.toContain(">—<")
})

test("TeamView never renders a free-text subagent form for deferred or restart-recovery child questions", () => {
  const recoveryText = "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box."
  const recoveryData: TeamPanelData = {
    ...data,
    tasks: [
      { sessionID: "ses_rec", parentID: "ses_root", description: "Held worker", state: "waiting", revision: 1, updatedAt: 1, stoppedRecovery: { itemID: "rvw_rec" }, question: { id: "qst_rec", text: recoveryText } },
    ],
  }
  const html = renderToString(() => <TeamView data={() => recoveryData} currentSessionID="ses_root" now={() => 1} sheet={false}
    onClose={() => {}} onOpen={() => {}} onCancel={noop} onAnswer={noop} onPin={noop} onContinueRecovery={noop} onLoadOlder={async () => {}} onViewShell={async () => ({ text: "", cursor: 0, size: 0, truncated: false })}
    onKillShell={noop} onOpenSideChat={() => {}} onCreateSideChat={async () => ({ status: "ok", sessionID: "ses_btw" })} onLoadOlderSideChats={async () => {}} />)
  expect(html).not.toContain("Answer subagent question")
  expect(html).not.toContain("<textarea")
  expect(html).toContain("This question is waiting in Review.")
})

const running = { id: "sh_live", ownerID: "ses_root", command: "fixture live", status: "running", startedAt: 1 } as const

test("an accepted kill is shown as requested until the shell reports an exit", () => {
  expect(shellStatusLabel(running, false)).toBe("running")
  expect(shellStatusLabel(running, true)).toBe("kill requested · exit not confirmed")
  expect(shellStatusLabel({ ...running, status: "killed", completedAt: 2 }, true)).toBe("killed")
  expect(shellStatusLabel({ ...running, status: "exited", completedAt: 2 }, true)).toBe("exited")
})

test("only an accepted kill is remembered; a failed or unknown outcome leaves the shell killable", () => {
  expect(recordKillOutcome({}, "sh_live", { status: "ok" })).toEqual({ sh_live: true })
  expect(recordKillOutcome({}, "sh_live", { status: "failed", message: "Shell is not running" })).toEqual({})
  expect(recordKillOutcome({}, "sh_live", { status: "unknown", message: "Check this shell before retrying" })).toEqual({})
  expect(recordKillOutcome({ sh_other: true }, "sh_live", { status: "ok" })).toEqual({ sh_other: true, sh_live: true })
})
