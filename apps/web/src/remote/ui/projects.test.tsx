import { expect, test } from "bun:test"
import { QueryClient, QueryObserver } from "@tanstack/solid-query"
import { renderToString } from "solid-js/web"
import { ProjectPanel, ProjectsPage, projectDirectoryTarget, type ProjectsData } from "./projects"
import type { ProjectDetail } from "../coordination"

const project: ProjectDetail = {
  id: "cgrp_sample", name: "Sample", revision: 1, active: true, created: 1, updated: 1,
  settings: { concurrency: 2 },
  master: { sessionID: "ses_master", title: "Lead", directory: "/workspace/master", state: "running", lastActivity: 1, pending: [] },
  members: [{ sessionID: "ses_member", title: "Member", directory: "/workspace/member", state: "waiting", lastActivity: 1,
    pending: [{ kind: "permission", requestID: "req_sample", summary: "Approve workspace access" }] }],
}

function projectData(): ProjectsData {
  const query = new QueryObserver<NonNullable<ReturnType<ProjectsData["query"]>["data"]>>(new QueryClient(), {
    queryKey: ["project-panel"], enabled: false,
    initialData: { groups: [], central: undefined },
    queryFn: async () => { throw new Error("Initial Project rows do not start queries") },
  })
  return {
    now: () => 1, notice: () => undefined, pending: () => false,
    freshness: () => ({ stale: false, text: "Updated just now", cause: undefined, lastGood: "Updated just now" }),
    get remote(): never { throw new Error("Initial Project rows do not read the connection") },
    query: () => query.getCurrentResult(),
    connected: () => true,
    ready: () => query.getCurrentResult().data,
    groups: () => [],
    creating: () => false,
    setCreating: () => { throw new Error("Unexpected creation change") },
    setPending: () => { throw new Error("Unexpected pending change") },
    setNotice: () => { throw new Error("Unexpected notice change") },
    dialog: () => undefined,
    setDialog: () => { throw new Error("Unexpected dialog change") },
    overviewOpen: () => true,
    toggleOverview: () => { throw new Error("Unexpected overview change") },
    run: async () => false,
    report: (result): result is { readonly reached: true } => result.reached,
    refresh: () => { throw new Error("Unexpected refresh") },
    membership: () => undefined,
    open: () => { throw new Error("Unexpected navigation") },
  }
}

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

test("Atelier gap: an empty Projects page has one New project action", () => {
  const html = renderToString(() => <ProjectsPage data={projectData()} />)
  expect(html).toContain("No projects")
  expect(html.match(/New project<\/button>/g)).toHaveLength(1)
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
  const [css, pages, tsx] = await Promise.all([read("projects.css"), read("management-pages.css"), read("projects.tsx")])
  const card = css.match(/\n\.project-card \{([^}]*)\}/)?.[1] ?? ""
  expect(card).toContain("background:transparent")
  expect(card).toContain("border-block-start:var(--yc-border-width) solid var(--yc-line-divider)")
  expect(card).not.toMatch(/box-shadow|border-radius:var\(--yc-radius-(?:sheet|card)\)/)
  expect(pages).not.toMatch(/\.project-card[^{]*\{[^}]*(?:background|box-shadow|border-radius)/)
  expect(css).toMatch(/@media \(min-width:768px\) \{[^@]*\.projects-shell \{[^}]*grid-template-columns:15\.5rem minmax\(0,1fr\)/)
  expect(css).toMatch(/@media \(min-width:1024px\) \{[^@]*\.projects-shell \{[^}]*grid-template-columns:18\.75rem minmax\(0,1fr\)/)
  expect(css).toMatch(/\.project-card h2 \{[^}]*font-family:var\(--yc-font-serif\)/)
  expect(tsx).toContain('<button class="button button--secondary project-open" aria-label={`Open project ${project().name}`}')
  expect(tsx).not.toContain('<button class="button button--primary" aria-label={`Open project')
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
