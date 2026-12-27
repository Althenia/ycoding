import { expect, test } from "bun:test"
import { QueryClient, QueryObserver } from "@tanstack/solid-query"
import { renderToString } from "solid-js/web"
import {
  ProjectPanel,
  ProjectsPage,
  applyProjectScreenTarget,
  projectDirectoryTarget,
  reconcileProjectSettingsDraft,
  resolveCommandScopeSelection,
  resolveCreatedProjectTarget,
  resolveProjectScreenEvent,
  resolveProjectSelectionID,
  shouldOfferDetachUndo,
  stopAndRemoveInput,
  submitProjectCreate,
  type ProjectsData,
} from "./projects"
import { ProjectHomeView } from "./project-home"
import { voiceScope } from "../voice-session"
import type { ProjectDetail } from "../coordination"
import { ProjectReadError, readProjectContinuity } from "../project-continuity"

const project: ProjectDetail = {
  id: "cgrp_sample", name: "Sample", revision: 1, active: true, created: 1, updated: 1,
  settings: { concurrency: 2 },
  master: { sessionID: "ses_master", title: "Lead", directory: "/workspace/master", state: "running", lastActivity: 1, pending: [] },
  members: [{ sessionID: "ses_member", title: "Member", directory: "/workspace/member", state: "waiting", lastActivity: 1,
    pending: [{ kind: "permission", requestID: "req_sample", summary: "Approve workspace access" }] }],
}

test("voice follows the root Session and only the active Project Master", () => {
  const session = { id: project.master.sessionID, archived: false }
  const master = { role: "master", detail: project } as const
  expect(voiceScope(session, undefined)).toBe("root")
  expect(voiceScope(session, master)).toBe(project.id)
  expect(voiceScope(session, { ...master, detail: { ...project, active: false } })).toBeUndefined()
  const member = { ...session, id: project.members[0]!.sessionID }
  expect(voiceScope(member, { role: "member", detail: project })).toBeUndefined()
  expect(voiceScope(member, master)).toBeUndefined()
  expect(voiceScope({ ...member, parentID: session.id }, undefined)).toBeUndefined()
  expect(voiceScope({ ...session, scope: "standalone" }, undefined)).toBeUndefined()
  expect(voiceScope({ ...session, archived: true }, master)).toBeUndefined()
})

function projectData(groups: NonNullable<ReturnType<ProjectsData["query"]>["data"]>["groups"] = [], connected = true, currentSessionID?: string, remote?: ProjectsData["remote"]): ProjectsData {
  const query = new QueryObserver<NonNullable<ReturnType<ProjectsData["query"]>["data"]>>(new QueryClient(), {
    queryKey: ["project-panel"], enabled: false,
    initialData: { groups, central: undefined },
    queryFn: async () => { throw new Error("Initial Project rows do not start queries") },
  })
  return {
    overviewReturn: {},
    now: () => 1, notice: () => undefined, pending: () => false,
    freshness: () => ({ stale: false, text: "Updated just now", cause: undefined, lastGood: "Updated just now" }),
    get remote(): ProjectsData["remote"] {
      if (remote !== undefined) return remote
      throw new Error("Initial Project rows do not read the connection")
    },
    query: () => query.getCurrentResult(),
    connected: () => connected,
    ready: () => query.getCurrentResult().data,
    groups: () => groups,
    creating: () => false,
    setCreating: () => { throw new Error("Unexpected creation change") },
    setPending: () => { throw new Error("Unexpected pending change") },
    setNotice: () => { throw new Error("Unexpected notice change") },
    dialog: () => undefined,
    setDialog: () => { throw new Error("Unexpected dialog change") },
    overviewOpen: () => true,
    toggleOverview: () => { throw new Error("Unexpected overview change") },
    run: async () => false,
    report: (result) => result.reached,
    refresh: () => { throw new Error("Unexpected refresh") },
    membership: () => undefined,
    currentSessionID: () => currentSessionID,
    open: () => { throw new Error("Unexpected navigation") },
  }
}

test("a removal refused for running work offers Stop and remove, which resends that removal with stop", () => {
  const input = { groupID: project.id, sessionID: "ses_member" }
  const message = "Projects: Session ses_member was not removed from the Project because work is running now. Use Stop and remove, or interrupt and cancel it first: Session ses_member is executing."
  const refused = { reached: false, message } as const
  expect(stopAndRemoveInput("coordination.detach", input, refused)).toEqual({ ...input, stop: true })
  expect(stopAndRemoveInput("coordination.detach", { ...input, stop: true }, refused)).toBeUndefined()
  expect(stopAndRemoveInput("coordination.attach", input, refused)).toBeUndefined()
  expect(stopAndRemoveInput("coordination.detach", input, { reached: false, message: "Projects: not a member" })).toBeUndefined()
  expect(stopAndRemoveInput("coordination.detach", input, { reached: true })).toBeUndefined()

  const data = projectData()
  data.notice = () => ({ tone: "danger", text: message, stopAndRemove: () => {} })
  const offered = renderToString(() => <ProjectPanel data={data} project={project} />)
  expect(offered).toContain(message)
  expect(offered).toContain(">Stop and remove</button>")
  data.notice = () => ({ tone: "danger", text: "Projects: not a member" })
  expect(renderToString(() => <ProjectPanel data={data} project={project} />)).not.toContain(">Stop and remove</button>")
})

test("Project rows keep waiting requests and navigation visible while details mount on demand", () => {
  const html = renderToString(() => <ProjectPanel data={projectData()} project={project} />)
  expect(html).toContain("Approve workspace access")
  expect(html).toContain('aria-label="Open session Member"')
  expect(html).toContain('aria-label="Details for Member"')
  expect(html).toContain('aria-expanded="false"')
  expect(html).not.toContain("/workspace/member")
  expect(html).not.toContain('aria-label="Delete session Member"')
  expect(html).toContain('aria-label="Project overview details" aria-expanded="true"')
  expect(html).toContain('aria-label="Project sessions" aria-expanded="true"')
  expect(html).toContain('aria-label="Project settings" aria-expanded="false"')
  expect(html).not.toContain("Save name")
})

test("a Project roster distinguishes membership, the selected Session and live work even with long titles", () => {
  const title = "Keep the original cursor while the transport reconnects and newer replies arrive"
  const notes = "Document the release checks and summarize the remaining compatibility notes"
  const group: ProjectDetail = { ...project, members: [
    project.members[0]!,
    { ...project.master, sessionID: "ses_carrier", title },
    { ...project.master, sessionID: "ses_notes", title: notes, state: "idle" },
    { ...project.master, sessionID: "ses_bundle", title: "Verify the signed bundle", state: "failed" },
  ] }
  const html = renderToString(() => <ProjectPanel data={projectData([], true, "ses_notes")} project={group} />)
  const rows = html.match(/<li class="project-member"[\s\S]*?<\/li>/g) ?? []
  expect(rows).toHaveLength(5)
  expect(rows.map(row => row.match(/class="project-badge[^"]*">(Master|Member)</)?.[1])).toEqual(["Master", "Member", "Member", "Member", "Member"])
  expect(rows.filter(row => row.includes('aria-current="true"'))).toEqual([rows[3]!])
  expect(rows[3]).toContain("Idle")
  expect(rows[1]).toContain("Waiting · permission")
  expect(rows[4]).toContain("Failed")
  for (const name of [title, notes]) {
    expect(html).toContain(`<strong class="project-member__title">${name}</strong>`)
    expect(html).toContain(`aria-label="Open session ${name}"`)
  }
  expect(html).toContain('aria-valuetext="1 of 2 running"')
})

test("roster titles have their own wrapping track, independent of roles, status and controls", async () => {
  const css = await Bun.file(new URL("projects.css", import.meta.url)).text()
  expect(css).toMatch(/\.project-member__head \{[^}]*grid-template-columns:minmax\(0,\s*1fr\)/)
  expect(css).toMatch(/\.project-member__meta \{[^}]*flex-wrap:wrap/)
  expect(css).toMatch(/\.project-member__title \{[^}]*overflow-wrap:anywhere/)
  expect(css).toMatch(/\.project-member__meta \.project-live[^}]*white-space:normal/)
})

test("Atelier gap: an empty Projects page has one New project action", () => {
  const html = renderToString(() => <ProjectsPage data={projectData()} />)
  expect(html).toContain("No projects")
  expect(html.match(/New project<\/button>/g)).toHaveLength(1)
})

test("the Projects overview heading holds only Focus, and search, refresh and New project sit under the Project boxes", () => {
  const html = renderToString(() => <ProjectsPage onFocus={() => undefined} data={projectData([{
    detail: project,
    summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
  }])} />)
  const heading = html.slice(html.indexOf('class="project-pagehead"'), html.indexOf("</header>"))
  expect(heading).toContain("Focus")
  expect(heading).not.toContain("<details")
  expect(heading).not.toContain('aria-label="New project"')
  const below = html.slice(html.indexOf("project-overview__actions"))
  for (const label of ["Search projects", "Refresh", "New project"]) expect(below).toContain(`aria-label="${label}"`)
  expect(html.indexOf("project-box__head")).toBeLessThan(html.indexOf("project-overview__actions"))
})

test("the selected Project starts with outcomes, not execution or member management", () => {
  const html = renderToString(() => <ProjectsPage projectID={project.id} data={projectData([{
    detail: project,
    summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
  }])} />)
  const sectionTitles = [...html.matchAll(/<h3\b[^>]*>([^<]+)<\/h3>/g)].map((match) => match[1]?.replaceAll("&amp;", "&"))
  expect(sectionTitles).toEqual(["Outcome", "Next", "Priorities & blocks", "Responsibilities", "Verified results", "Inbox", "Recorded decisions", "Project context"])
  expect(html).toContain("Open Master")
  expect(html).toContain('aria-label="Open session Member to review"')
  expect(html).not.toContain("Capacity &amp; activity")
  expect(html).not.toContain('aria-label="Delete session Member"')
  expect(html).not.toContain('aria-label="Open session Member"')
})

const publication = {
  groupID: project.id, masterSessionID: project.master.sessionID, groupRevision: project.revision, revision: "publication-2", active: true, changed: true, truncated: true,
  outcomes: [
    { workID: "work_first", kind: "assignment", objective: "Keep the runtime order", acceptance: "Check the published order", priority: 3, revision: 4, state: "blocked", occurrence: 1, dependsOnTaskIDs: ["msg_prior"] },
    { workID: "work_verify", kind: "assignment", objective: "Verify checkout", acceptance: "The checkout check succeeds", priority: 1, revision: 2, state: "verified", occurrence: 1, evidence: "Checkout check exited zero", dependsOnTaskIDs: [] },
    { workID: "work_review", kind: "assignment", objective: "Still needs review", acceptance: "Read check output", priority: 0, revision: 2, state: "review", occurrence: 1, dependsOnTaskIDs: [] },
    { workID: "work_watch", kind: "responsibility", objective: "Watch readiness", acceptance: "Check ongoing readiness", priority: 0, revision: 2, state: "watching", occurrence: 2, dependsOnTaskIDs: [] },
    { workID: "work_cancel", kind: "assignment", objective: "Cancel old migration", acceptance: "Old migration is no longer required", priority: 0, revision: 2, state: "cancelled", occurrence: 1, dependsOnTaskIDs: [] },
  ],
  workers: [{ sessionID: "ses_member", ownerSessionID: "ses_master", state: "waiting", pending: true, uncertain: false, stopped: false, taskID: "msg_verify" }],
  decisions: [{ key: "Migration sequence", value: "Check the database before switching traffic", revision: 5, workID: "work_first", supersedes: 4 }],
}

function knownHome(error?: ProjectReadError, selected = project, connected = true) {
  const parsed = readProjectContinuity({ data: publication }, project)
  expect(parsed).toBeDefined()
  return renderToString(() => <ProjectHomeView data={projectData([], connected)} project={selected} publication={parsed} error={error} enabled={connected} onRefresh={() => undefined} />)
}

function section(html: string, name: string) {
  return html.split(`data-section="${name}"`)[1]?.split("</section>")[0]?.replace(/<!--.*?-->/g, "") ?? ""
}

test("Home keeps same-key decisions in their published scopes before and after supersession", () => {
  const global = { key: "Destination", value: "Local build", revision: 1 }
  const first = { key: "Destination", value: "Preview build", workID: "work_first", revision: 1 }
  const review = { key: "Destination", value: "Review build", workID: "work_review", revision: 1 }
  const rows = (decision: typeof first & { supersedes?: number }) => {
    const snapshot = { ...publication, decisions: [global, decision, review] }
    const html = renderToString(() => <ProjectHomeView data={projectData()} project={project} publication={snapshot} enabled onRefresh={() => { throw new Error("Unexpected refresh") }} />)
    return [...section(html, "decisions").matchAll(/<li>(.*?)<\/li>/g)].map((row) => row[1]!.replace(/<[^>]*>/g, " ").replace(/\s+/g, " ").trim())
  }
  const projectChoice = "Destination Local build Revision 1"
  const reviewChoice = "Destination Review build Revision 1 · Work work_review"
  expect(rows(first)).toEqual([projectChoice, "Destination Preview build Revision 1 · Work work_first", reviewChoice])
  expect(rows({ ...first, value: "Test build", revision: 2, supersedes: 1 })).toEqual([
    projectChoice, "Destination Test build Revision 2 · Work work_first · Supersedes revision 1", reviewChoice,
  ])
})

test("the populated Home preserves server order, sections and reported provenance without making decisions", () => {
  const html = knownHome()
  expect(section(html, "outcome")).toContain("Keep the runtime order")
  expect(section(html, "outcome")).toContain("Review the pending requests in Inbox.")
  expect(section(html, "inbox")).toContain("Approve workspace access")
  expect(section(html, "priorities")).toContain("Still needs review")
  expect(section(html, "priorities")).not.toContain("Watch readiness")
  expect(section(html, "responsibilities")).toContain("Watch readiness")
  expect(section(html, "responsibilities")).toContain("msg_verify")
  expect(section(html, "verified")).toContain("Checkout check exited zero")
  expect(section(html, "verified")).not.toContain("Still needs review")
  expect(section(html, "decisions")).toContain("Supersedes revision 4")
  expect(section(html, "context")).toContain("publication-2")
  expect(section(html, "context")).toContain("Cancel old migration")
  expect(html).toContain("The runtime returned a partial publication")
  expect(html).not.toContain("<form")
})

test("Project provenance and cancellation disclosures own their expandable indicators", () => {
  const html = knownHome()
  const summaries = [...html.matchAll(/<summary>(.*?)<\/summary>/g)].map((match) => match[1])
  expect(summaries).toHaveLength(7)
  for (const summary of summaries) expect(summary).toMatch(/<svg[^>]+aria-hidden="true"/)
})

test("transport errors label a same-identity publication stale, while refusal and identity changes clear it", () => {
  const stale = knownHome(new ProjectReadError("Connection timed out", false))
  expect(stale).toContain("Showing the last confirmed publication.")
  expect(stale).toContain("Checkout check exited zero")
  const disconnected = knownHome(undefined, project, false)
  expect(disconnected).toContain("Disconnected. Showing the last confirmed Project publication.")
  expect(disconnected).toContain('aria-disabled="true"')
  for (const html of [knownHome(new ProjectReadError("Read denied", true)), knownHome(undefined, { ...project, revision: 2 })]) {
    expect(html).not.toContain("Keep the runtime order")
    expect(html).not.toContain("Checkout check exited zero")
    expect(html).not.toContain("publication-2")
    expect(html).toContain("Outcome not confirmed")
  }
})

test("Project context floats above the footer without claiming a chat column and wraps row identity", async () => {
  const css = await Bun.file(new URL("projects.css", import.meta.url)).text()
  expect(css).toMatch(/\.project-desktop \{[^}]*position:absolute;[^}]*anchor\(--project-footer top,/)
  expect(css).toMatch(/\.project-desktop\[hidden\] \{ display:none; \}/)
  expect(css).not.toMatch(/\.workspace[^{}]*\{[^}]*grid-template-columns/)
  expect(css).toMatch(/\.project-member strong[^}]*white-space:\s*normal/)
})

test("typed paths become directory targets and known choices keep their workspace", () => {
  expect(projectDirectoryTarget("  /srv/new app ", "")).toEqual({ target: { directory: "/srv/new app" } })
  expect(projectDirectoryTarget("~", "")).toEqual({ target: { directory: "~" } })
  expect(projectDirectoryTarget("~/code/x", "")).toEqual({ target: { directory: "~/code/x" } })
  expect(projectDirectoryTarget("/known", "wsp_known")).toEqual({ target: { workspace: "wsp_known" } })
  expect(projectDirectoryTarget("", "")).toEqual({ error: "Choose a directory" })
  for (const rejected of ["relative/dir", "~other/x", "C:work", "C:", "work\\repo", "\\\\fileserver", "\\\\fileserver\\", "\\\\?\\C:\\x"])
    expect(projectDirectoryTarget(rejected, "")).toMatchObject({ error: expect.stringContaining("Enter an absolute path") })
})

test("Windows, UNC and backslash home paths reach the target exactly as typed, trimming only the outer whitespace", () => {
  for (const typed of ["C:\\Work\\Repo", "d:/Work/Repo", "C:\\", "\\\\fileserver\\share\\Team Plan\\", "~\\notes", "~/notes", "/srv/new app"]) {
    expect(projectDirectoryTarget(typed, "")).toEqual({ target: { directory: typed } })
    expect(projectDirectoryTarget(`\t  ${typed}  \n`, "")).toEqual({ target: { directory: typed } })
  }
  expect(projectDirectoryTarget("C:\\Work\\ Repo ", "")).toEqual({ target: { directory: "C:\\Work\\ Repo" } })
})

test("Ledger: Projects uses a two-pane Atelier master-detail workspace with open hairline rows and serif hierarchy", async () => {
  const read = (name: string) => Bun.file(new URL(name, import.meta.url)).text()
  const [css, pages, home] = await Promise.all([read("projects.css"), read("management-pages.css"), read("project-home.tsx")])
  const card = css.match(/\n\.project-card \{([^}]*)\}/)?.[1] ?? ""
  expect(card).toContain("background:transparent")
  expect(card).toContain("border-block-start:var(--yc-border-width) solid var(--yc-line-divider)")
  expect(card).not.toMatch(/box-shadow|border-radius:var\(--yc-radius-(?:sheet|card)\)/)
  expect(pages).not.toMatch(/\.project-card[^{]*\{[^}]*(?:background|box-shadow|border-radius)/)
  expect(css).toMatch(/@media \(min-width:768px\) \{[^@]*\.projects-shell \{[^}]*grid-template-columns:15\.5rem minmax\(0,1fr\)/)
  expect(css).toMatch(/@media \(min-width:1024px\) \{[^@]*\.projects-shell \{[^}]*grid-template-columns:18\.75rem minmax\(0,1fr\)/)
  expect(css).toMatch(/\.project-card h2 \{[^}]*font-family:var\(--yc-font-serif\)/)
  expect(home).toContain('class={`button button--${props.primary ? "primary" : "secondary"} project-open`} aria-label={`Open Master conversation for ${props.project.name}`}')
  expect(home).not.toContain('class="button button--primary project-open"')
})

test("Atelier gap: Project coordination uses open rows and serif hierarchy", async () => {
  const css = await Bun.file(new URL("projects.css", import.meta.url)).text()
  expect(css).toMatch(/\.project-heading h1[^{}]*\{[^}]*var\(--yc-font-serif\)/)
  for (const selector of [".project-coordination__master", ".project-coordination__list li", ".project-coordination__request"]) {
    const row = css.split("\n").find((line) => line.startsWith(`${selector} {`)) ?? ""
    expect(row).not.toBe("")
    expect(row).not.toMatch(/background|box-shadow|border-radius/)
  }
  expect(css).toMatch(/\.project-coordination__list li \+ li \{[^}]*var\(--yc-line-divider\)/)
})

test("Screen 07 ProjectsPage does not offer restart without a confirmed stop", () => {
  const html = renderToString(() => (
    <ProjectsPage
      data={projectData([{
        detail: project,
        summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
      }])}
      onOpenTeam={() => {}}
      onStopProjectTasks={async () => ({ status: "ok" })}
      onRestartProjectTasks={async () => ({ status: "ok" })}
    />
  ))
  expect(html).toContain("Project Home")
  expect(html).toContain("View team")
  expect(html).toContain("Stop tasks")
  expect(html).not.toContain("Restart tasks")
})

test("Screens 82-86 preserve distinct jump targets and defer tab selection until a project resolves", () => {
  expect(applyProjectScreenTarget({ surface: "projects", creating: true }, undefined, "cgrp_a")).toEqual({
    creating: true,
  })
  expect(applyProjectScreenTarget({ surface: "projects", creating: false, tab: "home" }, "cgrp_a", "cgrp_a")).toEqual({
    creating: false,
    selection: { id: "cgrp_a", tab: "home" },
  })
  expect(applyProjectScreenTarget({ surface: "projects", creating: false, tab: "sessions" }, "cgrp_a", "cgrp_a")).toEqual({
    creating: false,
    selection: { id: "cgrp_a", tab: "sessions" },
  })
  expect(applyProjectScreenTarget({ surface: "projects", creating: false, tab: "settings" }, undefined, "cgrp_a")).toEqual({
    creating: false,
    selectProjectID: "cgrp_a",
    selection: { id: "cgrp_a", tab: "settings" },
  })
  expect(applyProjectScreenTarget({ surface: "projects", creating: false, tab: "execution" }, undefined, undefined)).toEqual({
    creating: false,
    pendingTab: "execution",
  })
})

test("Screen 82 resolves only a verified created Project Home and never falls back to a Session", () => {
  const bundle = {
    detail: project,
    summary: {
      id: project.id,
      name: project.name,
      revision: project.revision,
      active: project.active,
      created: project.created,
      updated: project.updated,
      masterSessionID: project.master.sessionID,
      memberCount: project.members.length,
      settings: project.settings,
    },
  }
  expect(resolveCreatedProjectTarget([bundle], project.master.sessionID)).toEqual({
    kind: "project-home",
    groupID: project.id,
  })
  expect(resolveCreatedProjectTarget([], project.master.sessionID, project)).toEqual({
    kind: "project-home",
    groupID: project.id,
  })
  expect(resolveCreatedProjectTarget([bundle], "ses_member")).toBeUndefined()
  expect(resolveCreatedProjectTarget([], "ses_new_master")).toBeUndefined()
  expect(resolveCreatedProjectTarget([], "ses_other_master", project)).toBeUndefined()
})

test("Screen 83 ProjectHomeView exposes Members, Settings, and Open board shortcuts when wired", () => {
  const parsed = readProjectContinuity({ data: publication }, project)
  expect(parsed).toBeDefined()
  const html = renderToString(() => (
    <ProjectHomeView
      data={projectData()}
      project={project}
      publication={parsed}
      enabled
      onRefresh={() => {}}
      onNavigateSection={() => {}}
    />
  ))
  const sectionTitles = [...html.matchAll(/<h3\b[^>]*>([^<]+)<\/h3>/g)].map((match) => match[1]?.replaceAll("&amp;", "&"))
  expect(sectionTitles).toEqual(["Outcome", "Next", "Priorities & blocks", "Responsibilities", "Verified results", "Inbox", "Recorded decisions", "Project context"])
  expect(html).toContain("Members")
  expect(html).toContain("Settings")
  expect(html).toContain("Open board")
})

test("Screen 07 ProjectsPage renders full-width v3 project-grid cards with sessions, team processes, and remove action", () => {
  const html = renderToString(() => (
    <ProjectsPage
      data={projectData([{
        detail: project,
        summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
      }])}
      work={() => () => ({ families: [{
        rootID: project.master.sessionID,
        tasks: [{
          sessionID: "ses_sub_1",
          parentID: project.master.sessionID,
          description: "Verify release build",
          agent: "verifier",
          modelLabel: "gemini-helium",
          state: "running",
          revision: 1,
          updatedAt: 2_000,
          startedAt: 1_000,
          projectID: "global",
          machineID: "mac_a",
          machineName: "MacBook Pro",
          directory: "/workspace/master",
          branch: "main",
        }],
        shells: [{
          id: "sh_proj_1",
          ownerID: "ses_sub_1",
          command: "cargo test --workspace",
          status: "running",
          startedAt: 1_500,
          cwd: "/workspace/master",
          pid: 7777,
          projectID: "global",
          machineID: "mac_a",
          machineName: "MacBook Pro",
        }],
      }], machineName: "Parity Mac" })}
      onOpenTeam={() => {}}
      onStopProjectTasks={async () => ({ status: "ok" })}
      onRestartProjectTasks={async () => ({ status: "ok" })}
    />
  ))
  expect(html).toContain("project-grid")
  expect(html).toContain("project-box")
  expect(html).toContain("/workspace/master")
  expect(html).toContain("Verify release build")
  expect(html).toContain("cargo test --workspace")
  expect(html).toContain("Remove Sample from list")
  expect(html).toContain("Project Home")
  expect(html).toContain("View team")
  expect(html).toContain("Stop tasks")
  expect(html).not.toContain("Restart tasks")
  expect(html).toContain("2 running")
  expect(html).toContain("Sample / MacBook Pro")
  expect(html).not.toContain("global /")
  expect(html).toContain(">Lead<")
})

test("ProjectsPage opens the two-pane ProjectDetails view when projectID is selected and offers Back to Projects", () => {
  const html = renderToString(() => (
    <ProjectsPage
      data={projectData([{
        detail: project,
        summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
      }])}
      projectID={project.id}
      onSelectProject={() => {}}
      onOpenTeam={() => {}}
      onStopProjectTasks={async () => ({ status: "ok" })}
      onRestartProjectTasks={async () => ({ status: "ok" })}
    />
  ))
  expect(html).toContain("projects-shell")
  expect(html).toContain("All projects")
  expect(html).toContain("Project Home")
})

test("Screens 83-86 render distinct headings and empty guidance when no projects exist yet", () => {
  const expected = [
    ["home", "Project Home", "Back to Projects"],
    ["sessions", "Project members", "Back to Projects"],
    ["settings", "Project settings", "Back to Projects"],
    ["execution", "Swarm board", "Back to Projects"],
  ] as const
  for (const [tab, heading, back] of expected) {
    const html = renderToString(() => (
      <ProjectsPage
        data={projectData([])}
        initialTab={tab}
      />
    ))
    expect(html).toContain(`<h1>${heading}</h1>`)
    expect(html).toContain(back)
    expect(html).not.toContain("<h2>No projects</h2>")
  }
})

test("resolveProjectScreenEvent distinguishes 07 overview from 83 Project Home and selects first project when none is open", () => {
  expect(resolveProjectScreenEvent(7, "cgrp_a", "cgrp_a")).toEqual({ kind: "overview" })
  expect(resolveProjectScreenEvent(82, "cgrp_a", "cgrp_a")).toEqual({ kind: "create" })
  expect(resolveProjectScreenEvent(83, undefined, "cgrp_a")).toEqual({
    kind: "detail",
    selectProjectID: "cgrp_a",
    selection: { id: "cgrp_a", tab: "home" },
  })
  expect(resolveProjectScreenEvent(84, undefined, "cgrp_a")).toEqual({
    kind: "detail",
    selectProjectID: "cgrp_a",
    selection: { id: "cgrp_a", tab: "sessions" },
  })
  expect(resolveProjectScreenEvent(85, "cgrp_b", "cgrp_a")).toEqual({
    kind: "detail",
    selection: { id: "cgrp_b", tab: "settings" },
  })
  expect(resolveProjectScreenEvent(86, undefined, undefined)).toEqual({
    kind: "empty",
    pendingTab: "execution",
  })
  expect(resolveProjectScreenEvent(88, undefined, "cgrp_a")).toBeUndefined()
})

test("ProjectsPage keeps #83-86 selection local instead of rewriting URL via onSelectProject", () => {
  const projectB: ProjectDetail = {
    ...project,
    id: "cgrp_beta",
    name: "Beta",
    master: { ...project.master, sessionID: "ses_master_beta", title: "Beta Lead" },
    members: [],
  }
  const groups = new Map<string, ProjectDetail>([
    [project.id, project],
    [projectB.id, projectB],
  ])

  for (const isPhone of [false, true]) {
    expect(resolveProjectSelectionID({
      propProjectID: projectB.id,
      activeSelectionID: project.id,
      closingInspectionID: undefined,
      createdProjectID: undefined,
      dataReady: true,
      isPhone,
      groups,
    })).toBe(projectB.id)
    expect(resolveProjectSelectionID({
      propProjectID: "cgrp_stale",
      activeSelectionID: projectB.id,
      closingInspectionID: undefined,
      createdProjectID: undefined,
      dataReady: true,
      isPhone,
      groups,
    })).toBe(projectB.id)
    expect(resolveProjectSelectionID({
      propProjectID: undefined,
      activeSelectionID: projectB.id,
      closingInspectionID: undefined,
      createdProjectID: undefined,
      dataReady: true,
      isPhone,
      groups,
    })).toBe(projectB.id)
  }
  expect(resolveProjectSelectionID({
    propProjectID: "cgrp_pending",
    activeSelectionID: project.id,
    closingInspectionID: undefined,
    createdProjectID: undefined,
    dataReady: false,
    isPhone: false,
    groups,
  })).toBe("cgrp_pending")
  expect(resolveProjectSelectionID({
    propProjectID: "cgrp_stale",
    activeSelectionID: "cgrp_other_device",
    closingInspectionID: undefined,
    createdProjectID: undefined,
    dataReady: true,
    isPhone: false,
    groups,
  })).toBe("cgrp_stale")

  for (const [screen, tab] of [[83, "home"], [84, "sessions"], [85, "settings"], [86, "execution"]] as const) {
    expect(resolveProjectScreenEvent(screen, undefined, project.id)).toEqual({
      kind: "detail",
      selectProjectID: project.id,
      selection: { id: project.id, tab },
    })
    expect(resolveProjectScreenEvent(screen, projectB.id, project.id)).toEqual({
      kind: "detail",
      selection: { id: projectB.id, tab },
    })
  }

  const bundles = [project, projectB].map((detail) => ({
    detail,
    summary: {
      id: detail.id,
      name: detail.name,
      revision: detail.revision,
      active: detail.active,
      created: detail.created,
      updated: detail.updated,
      masterSessionID: detail.master.sessionID,
      memberCount: detail.members.length,
      settings: detail.settings,
    },
  }))
  const client = new QueryClient()
  const remoteStub = {
    scope: () => undefined,
    state: () => ({ notificationFilter: { scope: "all" as const } }),
    store: { queryClient: client, setNotificationFilter: () => true },
    queries: {
      swarmBoard: () => ({
        queryKey: ["swarm-board-ssr"],
        enabled: false,
        queryFn: async () => { throw new Error("SSR test does not fetch swarm board") },
      }),
    },
  }
  const selectCalls: Array<{ readonly id: string | undefined; readonly replace: boolean | undefined }> = []
  const onSelectProject = (id: string | undefined, replace?: boolean) => {
    selectCalls.push({ id, replace })
  }
  const data = projectData(bundles, true, undefined, remoteStub as unknown as ProjectsData["remote"])

  const explicitHtml = renderToString(() => (
    <ProjectsPage data={data} projectID={projectB.id} initialTab="settings" onSelectProject={onSelectProject} />
  ))
  expect(explicitHtml).toContain("<h1>Project settings</h1>")
  expect(explicitHtml).toContain("Beta")

  const staleHtml = renderToString(() => (
    <ProjectsPage data={data} projectID="cgrp_stale" onSelectProject={onSelectProject} />
  ))
  expect(staleHtml).toContain("project-empty")
  expect(staleHtml).not.toContain("<h1>Project Home</h1>")

  const overviewHtml = renderToString(() => (
    <ProjectsPage data={data} onSelectProject={onSelectProject} />
  ))
  expect(overviewHtml).toContain("<h1>Projects</h1>")
  expect(overviewHtml).toContain("Sample")
  expect(overviewHtml).toContain("Beta")
  expect(selectCalls).toEqual([])
})

test("ProjectsPage clears local selection and pendingTab on close, leave with undefined projectID, and rail open", async () => {
  const source = await Bun.file(new URL("projects.tsx", import.meta.url)).text()
  const closeBody = source.slice(source.indexOf("const closeInspection = () => {"), source.indexOf("const openInspection ="))
  expect(closeBody).toContain("setPendingTab(undefined)")
  expect(closeBody).toContain("setActiveSelection(undefined)")
  expect(closeBody).toContain("setCreatedProject(undefined)")
  const activeEffect = source.slice(source.indexOf("createEffect(on(() => props.active,"), source.indexOf("resolveProjectScreenEvent(event.detail"))
  expect(activeEffect).toContain("previous === true && active === false && props.projectID === undefined")
  expect(activeEffect).toContain("setPendingTab(undefined)")
  expect(activeEffect).toContain("setActiveSelection(undefined)")
  const railClick = source.slice(source.indexOf("class=\"button button--ghost button--small\" onClick={() => {"), source.indexOf(">Project Home</button>"))
  expect(railClick).toContain("setPendingTab(undefined)")
})

test("Screens 83-86 render distinct page headings when a project is open in ProjectDetails", () => {
  const bundle = {
    detail: project,
    summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
  }
  const client = new QueryClient()
  const remoteStub = {
    scope: () => undefined,
    state: () => ({ notificationFilter: { scope: "all" as const } }),
    store: { queryClient: client, setNotificationFilter: () => true },
    queries: {
      swarmBoard: () => ({
        queryKey: ["swarm-board-ssr"],
        enabled: false,
        queryFn: async () => { throw new Error("SSR test does not fetch swarm board") },
      }),
    },
  }
  const dataWithRemote = projectData([bundle], true, undefined, remoteStub as unknown as ProjectsData["remote"])
  const cases = [
    ["home", "Project Home"],
    ["sessions", "Project members"],
    ["settings", "Project settings"],
    ["execution", "Swarm board"],
  ] as const
  for (const [tab, heading] of cases) {
    const html = renderToString(() => (
      <ProjectsPage
        data={dataWithRemote}
        projectID={project.id}
        initialTab={tab}
      />
    ))
    expect(html).toContain(`<h1>${heading}</h1>`)
    expect(html).toContain("All projects")
  }
})

test("projects.css references only defined --yc-* tokens and styles the Outcome banner", async () => {
  const [css, tokens] = await Promise.all([
    Bun.file(new URL("projects.css", import.meta.url)).text(),
    Bun.file(new URL("../../styles/tokens.css", import.meta.url)).text(),
  ])
  const defined = new Set([...tokens.matchAll(/(--yc-[a-zA-Z0-9-]+)\s*:/g)].map((m) => m[1]))
  const used = [...new Set([...css.matchAll(/var\((--yc-[a-zA-Z0-9-]+)/g)].map((m) => m[1]))]
  const missing = used.filter((token) => !defined.has(token))
  expect(missing).toEqual([])
  expect(css).toMatch(/\.project-home__section\[data-section="outcome"\][^}]*border-radius:var\(--yc-radius-sheet\)/)
})

const masterWorkspace = { id: "ws_master", projectID: "repo_shared", directory: project.master.directory, workspaceID: "wsp_a", branch: "release/v3" }

function projectOverview(workspaces: NonNullable<Parameters<typeof ProjectsPage>[0]["workspaces"]>, connected = true, directory = project.master.directory) {
  const detail = { ...project, master: { ...project.master, directory, workspaceID: "wsp_a" } }
  return renderToString(() => <ProjectsPage data={projectData([{
    detail,
    summary: { id: detail.id, name: detail.name, revision: detail.revision, active: detail.active, created: detail.created, updated: detail.updated, masterSessionID: detail.master.sessionID, memberCount: detail.members.length, settings: detail.settings },
  }], connected)} workspaces={workspaces} work={() => () => ({
    machineName: "MacBook Pro",
    families: [{ rootID: project.master.sessionID, tasks: [
      { sessionID: "ses_other", parentID: project.master.sessionID, description: "Other checkout", state: "running", revision: 1, updatedAt: 2_000, directory: "/other", branch: "other-branch" },
      { sessionID: "ses_bare", parentID: project.master.sessionID, description: "Build API", state: "running", revision: 1, updatedAt: 2_000 },
    ], shells: [] }],
  })} />)
}

test("Screen 07 uses the Master’s exact workspace for the path and tooltip, not the running child’s branch", () => {
  const html = projectOverview([
    { ...masterWorkspace, id: "ws_other", workspaceID: "wsp_b", branch: "wrong-workspace" },
    masterWorkspace,
  ])
  expect(html).toContain('title="/workspace/master · release/v3"')
  expect(html).toContain("<span> · release/v3</span>")
  expect(html).not.toContain("other-branch")
  expect(html).not.toContain("wrong-workspace")
  expect(html).toContain("MacBook Pro · 2 sessions")
  expect(html).toContain("2 running")
})

test("Screen 07 shows distinct folder tails for long paths with a common prefix and keeps the full path and branch accessible", () => {
  for (const name of ["payments-app", "payments-api"]) {
    const directory = `/Users/dev/work/checkouts/release/services/${name}`
    const html = projectOverview([{ ...masterWorkspace, directory }], true, directory)
    const row = html.match(/<[^>]+class="project-box__path"[^>]*>/)?.[0] ?? ""
    expect(row).toContain(`title="${directory} · release/v3"`)
    expect(row).toContain(`aria-label="${directory} · release/v3"`)
    expect(html).toContain(`<span>/Users/…/services/${name}</span>`)
    expect(html).toContain("<span> · release/v3</span>")
  }
})

test("Screen 07 keeps the path alone without a unique connected Master branch observation", () => {
  for (const rows of [[], [{ ...masterWorkspace, workspaceID: undefined }], [{ ...masterWorkspace, directory: "/workspace/master " }],
    [{ ...masterWorkspace, branch: "  " }], [{ ...masterWorkspace, branch: undefined }],
    [masterWorkspace, { ...masterWorkspace, id: "duplicate", branch: "other" }]]) {
    expect(projectOverview(rows)).toContain('title="/workspace/master"')
  }
  expect(projectOverview([masterWorkspace], false)).toContain('title="/workspace/master"')
})

test("ProjectDetails hides Restart tasks until a confirmed stop is reported in work", () => {
  const client = new QueryClient()
  const remoteStub = {
    scope: () => undefined,
    state: () => ({ notificationFilter: { scope: "all" as const } }),
    store: { queryClient: client, setNotificationFilter: () => true },
    queries: {
      swarmBoard: () => ({
        queryKey: ["swarm-board-ssr"],
        enabled: false,
        queryFn: async () => { throw new Error("SSR test does not fetch swarm board") },
      }),
    },
  } as unknown as ProjectsData["remote"]
  const html = renderToString(() => (
    <ProjectsPage
      data={projectData([{
        detail: project,
        summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
      }], true, undefined, remoteStub)}
      projectID={project.id}
      initialTab="execution"
      work={() => () => ({ families: [], restartable: false })}
      onStopProjectTasks={async () => ({ status: "ok" })}
      onRestartProjectTasks={async () => ({ status: "ok" })}
    />
  ))
  expect(html).toContain("Stop tasks")
  expect(html).not.toContain("Restart tasks")
})

test("ProjectHomeView does not render empty worker responsibilities alongside watching outcomes", () => {
  const publication = readProjectContinuity({ data: {
    groupID: project.id,
    groupRevision: project.revision,
    masterSessionID: project.master.sessionID,
    revision: "publication-watch-1",
    active: true,
    changed: true,
    truncated: false,
    outcomes: [{
      workID: "work_watch",
      revision: 1,
      occurrence: 1,
      kind: "responsibility",
      objective: "Watch release checks",
      acceptance: "Checks stay green",
      state: "watching",
      priority: 1,
      dependsOnTaskIDs: [],
    }],
    workers: [],
    decisions: [],
  } }, project)
  expect(publication).toBeDefined()
  const html = renderToString(() => (
    <ProjectHomeView
      data={projectData()}
      project={project}
      publication={publication}
      enabled
      onRefresh={() => {}}
    />
  ))
  expect(html).toContain("Watch release checks")
  expect(html).not.toContain("No worker responsibilities reported.")
})

test("ProjectBoard shows disconnected guidance instead of Reading Swarm Board while offline", () => {
  const client = new QueryClient()
  const remoteStub = {
    scope: () => undefined,
    state: () => ({ notificationFilter: { scope: "all" as const } }),
    store: { queryClient: client, setNotificationFilter: () => true },
    queries: {
      swarmBoard: () => ({
        queryKey: ["swarm-board-offline"],
        enabled: false,
        queryFn: async () => { throw new Error("offline") },
      }),
    },
  } as unknown as ProjectsData["remote"]
  const html = renderToString(() => (
    <ProjectsPage
      data={projectData([{
        detail: project,
        summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
      }], false, undefined, remoteStub)}
      projectID={project.id}
      initialTab="execution"
    />
  ))
  expect(html).not.toContain("Reading Swarm Board…")
  expect(html).toContain("Reconnect the machine to read Swarm Board.")
})

test("projects.css spans Recorded decisions full width at 1280px, wraps project-box header, and collapses projects-metrics at narrow widths", async () => {
  const css = await Bun.file(new URL("projects.css", import.meta.url)).text()
  expect(css).toContain('[data-section="decisions"]')
  expect(css).toMatch(/\.project-box__head\s*\{[^}]*flex-wrap:wrap/)
  expect(css).toMatch(/\.project-box__path > span \+ span\s*\{[^}]*white-space:nowrap/)
  expect(css).toMatch(/@media \(max-width:767px\)[^@]*\.projects-metrics\s*\{[^}]*repeat\(2/)
})

test("Screen 82 CreateProject renders start-aligned compact form with collapsed Workspace and Master session disclosures", () => {
  const client = new QueryClient()
  const remoteStub = {
    scope: () => undefined,
    state: () => ({ notificationFilter: { scope: "all" as const }, selectedWorkspaceID: undefined }),
    store: { queryClient: client, setNotificationFilter: () => true },
    queries: {
      workspaces: () => ({ queryKey: ["workspaces-create"], enabled: false, queryFn: async () => [] }),
      sessions: () => ({ queryKey: ["sessions-create"], enabled: false, queryFn: async () => ({ items: [] }) }),
      projectCandidates: () => ({ queryKey: ["project-candidates-create"], enabled: false, queryFn: async () => [] }),
    },
  } as unknown as ProjectsData["remote"]
  const base = projectData([], false, undefined, remoteStub)
  const html = renderToString(() => (
    <ProjectsPage
      data={{ ...base, creating: () => true }}
      projectID={undefined}
    />
  ))
  expect(html).toContain("Project coordination")
  expect(html).toContain(">New project</h1>")
  expect(html).toContain(">Name<")
  expect(html).toContain(">Outcome<")
  expect(html).toContain(">Workspace<")
  expect(html).toContain(">Master session<")
  expect(html).toContain("project-create__outcome")
  expect(html).toContain('rows="1"')
  expect(html).toContain("From Master session")
  expect(html).toContain("Existing session")
  expect(html).not.toMatch(/<details[^>]*class="[^"]*project-field--disclosure[^"]*"[^>]*\sopen(?:=|[\s>])/)
  expect(html).not.toContain("<span>1</span>Name")
  expect(html).not.toContain("<span>2</span>Workspace")
  expect(html).not.toContain("<span>3</span>Master")
  expect(html).not.toContain("<span>4</span>Outcome")
  expect(html).not.toContain("project-create__summary")
  expect(html).not.toContain("Project draft")
  expect(html).not.toContain("project-create__primary")
  expect(html).not.toContain("Name it, set an optional outcome")
  expect(html).toContain('maxlength="120"')
  expect(html).toContain('maxlength="2000"')
  expect(html).toContain('placeholder="What should the team deliver?"')
  expect(html).not.toContain("Does not create a task")
  expect(html).not.toContain("Not supported on project creation")
  expect(html).toContain("Cancel")
  expect(html).toContain("Create project")
  expect(html.indexOf("Name")).toBeLessThan(html.indexOf("Outcome"))
  expect(html.indexOf("Outcome")).toBeLessThan(html.indexOf("Workspace"))
  expect(html.indexOf("Workspace")).toBeLessThan(html.indexOf("Master session"))
  expect(html.indexOf("Create project")).toBeLessThan(html.indexOf("Cancel"))
})

test("ProjectHomeView shows persisted project.outcome without replacing continuity outcome", () => {
  const data = projectData([{
    detail: { ...project, outcome: "User outcome metadata" },
    summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
  }], true)
  const withOnlyMetadata = renderToString(() => (
    <ProjectHomeView
      data={data}
      project={{ ...project, outcome: "User outcome metadata" }}
      enabled
      onRefresh={() => {}}
    />
  ))
  expect(withOnlyMetadata).toContain("User outcome metadata")
  expect(withOnlyMetadata).toContain("data-project-outcome")

  const continuity = {
    projectID: project.id,
    groupID: project.id,
    groupRevision: project.revision,
    active: project.active,
    changed: false,
    revision: String(project.revision),
    masterSessionID: project.master.sessionID,
    generatedAt: 1,
    truncated: false,
    outcomes: [{
      workID: "wrk_1",
      kind: "goal",
      objective: "Continuity objective",
      acceptance: "All checks green",
      priority: 1,
      revision: 1,
      state: "active",
      occurrence: 1,
      dependsOnTaskIDs: [],
    }],
    workers: [],
    decisions: [],
  }
  const withBoth = renderToString(() => (
    <ProjectHomeView
      data={data}
      project={{ ...project, outcome: "User outcome metadata" }}
      publication={continuity}
      enabled
      onRefresh={() => {}}
    />
  ))
  expect(withBoth).toContain("User outcome metadata")
  expect(withBoth).toContain("Continuity objective")
  expect(withBoth).toContain("All checks green")
})

test("submitProjectCreate routes once on incidental hydration and ignores stale workspace, form, or device changes", async () => {
  const createdProject: ProjectDetail = { ...project, id: "cgrp_created", name: "Created" }
  const makeFixture = (scenario: "hydrate" | "switch-workspace" | "inactive-form" | "switch-device") => {
    let selectedWorkspaceID: string | undefined = scenario === "hydrate" ? undefined : "ws_a"
    let deviceID = "dev_1"
    let creating = true
    let active = true
    let pending = false
    let routedCount = 0
    let lastRouted: ProjectDetail | undefined
    let observedCurrent: boolean | undefined
    const reported: Array<{ reached: boolean; message: string }> = []
    const data = {
      remote: {
        scope: () => ({ deviceID, generation: 1 }),
        state: () => ({ selectedWorkspaceID }),
        queries: {
          changeCoordination: async (
            _scope: unknown,
            _operation: unknown,
            _input: unknown,
            isCurrent?: () => boolean,
          ) => {
            if (scenario === "hydrate") selectedWorkspaceID = "ws_a"
            if (scenario === "switch-workspace") selectedWorkspaceID = "ws_b"
            if (scenario === "inactive-form") active = false
            if (scenario === "switch-device") deviceID = "dev_2"
            observedCurrent = isCurrent?.()
            return { reached: true, message: "", project: createdProject }
          },
        },
      },
      groups: () => [],
      creating: () => creating,
      pending: () => pending,
      setPending: (value: boolean) => { pending = value },
      setNotice: () => {},
      setCreating: (value: boolean) => { creating = value },
      report: (result: { reached: boolean; message: string }) => {
        reported.push(result)
        return result.reached
      },
    } as unknown as ProjectsData
    return {
      data,
      isActive: () => active,
      getCreating: () => creating,
      getRoutedCount: () => routedCount,
      getLastRouted: () => lastRouted,
      getObservedCurrent: () => observedCurrent,
      onCreated: (next: ProjectDetail) => {
        routedCount += 1
        lastRouted = next
      },
      reported,
    }
  }

  const draft = {
    name: "Created",
    outcome: "",
    source: "existing" as const,
    masterSessionID: project.master.sessionID,
    path: "",
    workspace: "",
    title: "",
  }

  const hydrated = makeFixture("hydrate")
  const hydratedResult = await submitProjectCreate(hydrated.data, draft, {
    onCreated: hydrated.onCreated,
    isActive: hydrated.isActive,
  })
  expect(hydratedResult.status).toBe("created")
  expect(hydrated.getObservedCurrent()).toBe(true)
  expect(hydrated.getCreating()).toBe(false)
  expect(hydrated.getRoutedCount()).toBe(1)
  expect(hydrated.getLastRouted()?.id).toBe("cgrp_created")

  for (const stale of ["switch-workspace", "inactive-form", "switch-device"] as const) {
    const fixture = makeFixture(stale)
    const result = await submitProjectCreate(fixture.data, draft, {
      onCreated: fixture.onCreated,
      isActive: fixture.isActive,
    })
    expect(result.status).toBe("ignored")
    expect(fixture.getObservedCurrent()).toBe(false)
    expect(fixture.getCreating()).toBe(true)
    expect(fixture.getRoutedCount()).toBe(0)
    expect(fixture.reported).toEqual([])
  }
})

test("resolveProjectSelectionID falls back from stale projectID only to a valid current-device selection", () => {
  const validGroups = new Map([["cgrp_a", project]])
  expect(resolveProjectSelectionID({
    propProjectID: "cgrp_deleted",
    activeSelectionID: "cgrp_a",
    closingInspectionID: undefined,
    createdProjectID: undefined,
    dataReady: true,
    isPhone: false,
    groups: validGroups,
  })).toBe("cgrp_a")

  expect(resolveProjectSelectionID({
    propProjectID: "cgrp_deleted",
    activeSelectionID: "cgrp_other_device",
    closingInspectionID: undefined,
    createdProjectID: undefined,
    dataReady: true,
    isPhone: false,
    groups: validGroups,
  })).toBe("cgrp_deleted")

  expect(resolveProjectSelectionID({
    propProjectID: "cgrp_a",
    activeSelectionID: "cgrp_other",
    closingInspectionID: "cgrp_a",
    createdProjectID: undefined,
    dataReady: true,
    isPhone: true,
    groups: validGroups,
  })).toBeUndefined()

  expect(resolveProjectSelectionID({
    propProjectID: "cgrp_created",
    activeSelectionID: undefined,
    closingInspectionID: undefined,
    createdProjectID: "cgrp_created",
    dataReady: true,
    isPhone: false,
    groups: validGroups,
  })).toBe("cgrp_created")
})

test("reconcileProjectSettingsDraft protects dirty fields across refresh and resets on scope change", () => {
  const kept = reconcileProjectSettingsDraft({
    sameScope: true,
    nameDirty: true,
    concurrencyDirty: true,
    currentName: "Unsaved project title",
    currentCapped: true,
    currentLimit: "4",
    nextName: "Release train",
    nextConcurrency: 2,
  })
  expect(kept).toEqual({
    name: "Unsaved project title",
    capped: true,
    limit: "4",
    nameDirty: true,
    concurrencyDirty: true,
  })

  const partial = reconcileProjectSettingsDraft({
    sameScope: true,
    nameDirty: true,
    concurrencyDirty: false,
    currentName: "Unsaved project title",
    currentCapped: false,
    currentLimit: "1",
    nextName: "Release train",
    nextConcurrency: 3,
  })
  expect(partial).toEqual({
    name: "Unsaved project title",
    capped: true,
    limit: "3",
    nameDirty: true,
    concurrencyDirty: false,
  })

  const switched = reconcileProjectSettingsDraft({
    sameScope: false,
    nameDirty: true,
    concurrencyDirty: true,
    currentName: "Old device draft",
    currentCapped: true,
    currentLimit: "9",
    nextName: "Other device project",
    nextConcurrency: null,
  })
  expect(switched).toEqual({
    name: "Other device project",
    capped: false,
    limit: "1",
    nameDirty: false,
    concurrencyDirty: false,
  })
})

test("resolveCommandScopeSelection keeps explicit project tab across device scope changes and clears local selections", () => {
  expect(resolveCommandScopeSelection({
    current: { id: "cgrp_a", tab: "settings" },
    propProjectID: "cgrp_a",
    initialTab: "settings",
  })).toEqual({ id: "cgrp_a", tab: "settings" })

  expect(resolveCommandScopeSelection({
    current: { id: "cgrp_a", tab: "settings" },
    propProjectID: "cgrp_a",
    initialTab: undefined,
  })).toEqual({ id: "cgrp_a", tab: "settings" })

  expect(resolveCommandScopeSelection({
    current: { id: "cgrp_other", tab: "execution" },
    propProjectID: "cgrp_a",
    initialTab: "settings",
  })).toEqual({ id: "cgrp_a", tab: "settings" })

  expect(resolveCommandScopeSelection({
    current: { id: "cgrp_a", tab: "settings" },
    propProjectID: undefined,
    initialTab: undefined,
  })).toBeUndefined()
})

test("Screen 84 offers Undo removal after an unconfirmed detach when the refreshed roster shows the member absent", () => {
  const withoutMember = [{
    detail: { ...project, members: [] },
    summary: { id: project.id, name: project.name, revision: 2, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: 0, settings: project.settings },
  }]
  const withMember = [{
    detail: project,
    summary: { id: project.id, name: project.name, revision: 1, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: 1, settings: project.settings },
  }]
  expect(shouldOfferDetachUndo({ reached: true, unconfirmed: false, groups: withMember, projectID: project.id, sessionID: "ses_member" })).toBe(true)
  expect(shouldOfferDetachUndo({ reached: false, unconfirmed: true, groups: withoutMember, projectID: project.id, sessionID: "ses_member" })).toBe(true)
  expect(shouldOfferDetachUndo({ reached: false, unconfirmed: true, groups: withMember, projectID: project.id, sessionID: "ses_member" })).toBe(false)
  expect(shouldOfferDetachUndo({ reached: false, unconfirmed: true, groups: [], projectID: project.id, sessionID: "ses_member" })).toBe(false)
  expect(shouldOfferDetachUndo({ reached: false, unconfirmed: false, groups: withoutMember, projectID: project.id, sessionID: "ses_member" })).toBe(false)
})

test("Screen 83 ProjectHomeView renders Project context heading and an Inbox jump action in Next", () => {
  const data = projectData([{
    detail: project,
    summary: { id: project.id, name: project.name, revision: project.revision, active: project.active, created: project.created, updated: project.updated, masterSessionID: project.master.sessionID, memberCount: project.members.length, settings: project.settings },
  }], true)
  const html = renderToString(() => (
    <ProjectHomeView
      data={data}
      project={project}
      enabled
      onRefresh={() => {}}
      onNavigateSection={() => {}}
    />
  ))
  expect(html).toContain(">Project context</h3>")
  expect(html).toContain(">Inbox</button>")
})

test("Project Home, members and settings open as focused pages that keep every Project action reachable", () => {
  const remote = { scope: () => undefined, state: () => ({ notificationFilter: { scope: "all" } }), store: { queryClient: new QueryClient() } } as unknown as ProjectsData["remote"]
  const data = () => projectData([{ detail: project, name: project.name }] as never, true, undefined, remote)
  const html = (tab: "home" | "sessions" | "settings") => renderToString(() => <ProjectsPage data={data()} projectID={project.id} initialTab={tab} />)
  for (const tab of ["home", "sessions", "settings"] as const) {
    expect(html(tab)).not.toContain("projects-rail")
    expect(html(tab)).not.toContain('role="tablist"')
    expect(html(tab)).toContain("All projects")
    expect(html(tab)).toContain("Execution")
  }
  expect(html("home")).toContain("Open Master")
  expect(html("sessions")).toContain('aria-label="Detach Member"')
  for (const text of ["Add existing", "New member", "Project Home"]) expect(html("sessions")).toContain(text)
  for (const text of ["Concurrent members", "Notify", "Project members", "Done", "More project settings"]) expect(html("settings")).toContain(text)
})

test("Usage and Projects page titles are semibold, and Notify is as wide as its choice", async () => {
  const { declarationsWhere, readStylesheet } = await import("../../styles/css-rules")
  const rules = async (file: string, match: (header: string) => boolean) => declarationsWhere(await readStylesheet(file), (rule) => match(rule.header) && rule.conditions.length === 0)
  const title = { "font-weight": "var(--yc-weight-semibold)", "font-family": "var(--yc-font-sans)" }
  expect(await rules("../remote/ui/management-pages.css", (header) => header === ".usage-head h1")).toMatchObject(title)
  expect(await rules("../remote/ui/projects.css", (header) => header === ".project-pagehead h1")).toMatchObject(title)
  expect(await rules("../remote/ui/access-pages.css", (header) => header === ".project-notify .project-notify__select")).toMatchObject({ "inline-size": "auto", flex: "none" })
})
