import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import { createServer, type Plugin, type ViteDevServer } from "vite"
import solidPlugin from "vite-plugin-solid"
import { decodeBoolean, decodeNumber, decodeString, launchBrowser } from "./cdp"
import { freePort } from "./free-port"

const executable = process.env.YCODING_WEB_CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
const webRoot = fileURLToPath(new URL("..", import.meta.url))
const virtualEntryID = "/__projects-v3-entry.tsx"
const resolvedVirtualEntryID = join(webRoot, "__projects-v3-entry.tsx")

const harnessSource = `
import { createSignal } from "solid-js"
import { render } from "solid-js/web"
import { QueryClient } from "@tanstack/solid-query"
import "/src/styles/tokens.css"
import { ProjectsPage, ProjectStatus } from "/src/remote/ui/projects"
import { ProjectHomeView } from "/src/remote/ui/project-home"
import { readProjectContinuity } from "/src/remote/project-continuity"

const makeProject = (id, name, dir, active = true) => ({
  id,
  name,
  revision: 1,
  active,
  created: 1,
  updated: 1,
  settings: { concurrency: 2 },
  master: { sessionID: "ses_master_" + id, title: name + " Lead", directory: dir, state: "running", lastActivity: 1000, pending: [] },
  members: [{ sessionID: "ses_member_" + id, title: name + " Worker", directory: dir + "/sub", state: "waiting", lastActivity: 1500, pending: [{ kind: "permission", requestID: "req_" + id, summary: "Approve " + name }] }],
})

const bundleOf = (detail) => ({
  detail,
  summary: { id: detail.id, name: detail.name, revision: detail.revision, active: detail.active, created: detail.created, updated: detail.updated, masterSessionID: detail.master.sessionID, memberCount: detail.members.length, settings: detail.settings },
})

const sampleA = makeProject("cgrp_a", "Alpha", "/workspace/alpha")
const sampleB = makeProject("cgrp_b", "Beta", "/workspace/beta")
const pubA = readProjectContinuity({ data: {
  groupID: sampleA.id,
  groupRevision: sampleA.revision,
  masterSessionID: sampleA.master.sessionID,
  revision: "pub-1",
  active: true,
  changed: true,
  truncated: false,
  outcomes: [
    { workID: "w_watch", kind: "responsibility", objective: "Watch CI", acceptance: "Green", priority: 1, revision: 1, state: "watching", occurrence: 1, dependsOnTaskIDs: [] },
    { workID: "w_main", kind: "assignment", objective: "Ship beta", acceptance: "Verified", priority: 2, revision: 1, state: "verified", occurrence: 1, dependsOnTaskIDs: [] },
  ],
  workers: [],
  decisions: [{ key: "Voice route", value: "Keep both providers", revision: 1 }],
} }, sampleA)

function App() {
  const params = new URLSearchParams(location.search)
  const scenario = params.get("scenario") ?? "overview"
  const client = new QueryClient()
  const [connected, setConnected] = createSignal(params.get("offline") !== "1")
  const [creating, setCreating] = createSignal(false)
  const [projectID, setProjectID] = createSignal(params.get("project") || undefined)
  const [selectedWS, setSelectedWS] = createSignal(params.get("ws") || undefined)
  const [restartable, setRestartable] = createSignal(params.get("restartable") === "1")
  const [events, setEvents] = createSignal([])
  const record = (e) => setEvents((list) => [...list, e])
  const groups = [bundleOf(sampleA), bundleOf(sampleB)]
  const [deviceID, setDeviceID] = createSignal("mac_a")
  const remoteStub = {
    scope: () => ({ deviceID: deviceID(), generation: 1 }),
    state: () => ({ notificationFilter: { scope: "all" }, selectedWorkspaceID: selectedWS() }),
    store: { queryClient: client, setNotificationFilter: () => true },
    queries: {
      projectCandidates: () => ({ queryKey: ["cands"], enabled: false, queryFn: async () => [] }),
      workspaces: () => ({ queryKey: ["ws"], enabled: connected(), queryFn: async () => [{ id: "ws_1", projectID: "proj_1", directory: "/workspace/selected", name: "Selected" }] }),
      swarmBoard: () => ({ queryKey: ["swarm", connected()], enabled: false, queryFn: async () => { throw new Error("unused") } }),
      projectContinuity: () => ({ queryKey: ["cont"], enabled: false, queryFn: async () => pubA }),
      createProjectSession: async () => ({ reached: true, sessionID: "ses_new" }),
      deleteProjectSession: async () => ({ reached: true }),
    },
  }
  const data = {
    remote: remoteStub,
    query: () => ({ data: { groups }, isError: false, isFetching: false, dataUpdatedAt: 1000, errorUpdatedAt: 0, error: undefined }),
    connected,
    ready: () => ({ groups }),
    groups: () => groups,
    now: () => 5000,
    creating,
    setCreating,
    pending: () => false,
    setPending: () => {},
    notice: () => undefined,
    setNotice: () => {},
    dialog: () => undefined,
    setDialog: () => {},
    overviewOpen: () => true,
    toggleOverview: () => {},
    run: async () => true,
    report: () => true,
    refresh: () => record("refresh"),
    currentSessionID: () => undefined,
    membership: () => undefined,
    freshness: () => ({ text: "Stale", stale: true, cause: "Timeout", lastGood: "Updated 1m ago" }),
    open: (id) => record("open:" + id),
  }

  window.__projectsV3 = {
    setDeviceID,
    setConnected,
    setCreating,
    setProjectID,
    setSelectedWS,
    setRestartable,
    getEvents: () => events(),
    dispatchScreen: (detail) => window.dispatchEvent(new CustomEvent("ycoding-screen", { detail })),
  }

  if (scenario === "home") {
    return (
      <div style="padding:16px">
        <ProjectHomeView data={data} project={sampleA} publication={pubA} enabled onRefresh={() => record("refresh")} />
      </div>
    )
  }

  if (scenario === "status") {
    return (
      <div style="padding:32px">
        <ProjectStatus project={sampleA} data={data} />
      </div>
    )
  }

  return (
    <div class="app app--projects" style="height:100vh;overflow:auto">
      <div class="workspace__scroll">
        <ProjectsPage
          data={data}
          projectID={projectID()}
          initialTab={params.get("tab") || undefined}
          onSelectProject={(id) => { record("select:" + String(id)); setProjectID(id) }}
          onOpenTeam={(pid, rid) => record("team:" + pid + ":" + String(rid))}
          onRemoveProject={async (id) => { record("remove:" + id); return { status: "ok" } }}
          onStopProjectTasks={async (id) => { record("stop:" + id); setRestartable(true); return { status: "ok" } }}
          onRestartProjectTasks={async (id) => { record("restart:" + id); setRestartable(false); return { status: "ok" } }}
          work={(getProject) => () => ({
            families: [{
              rootID: getProject().master.sessionID,
              tasks: [
                { sessionID: "t_other", parentID: getProject().master.sessionID, description: "Other dir", agent: "worker", state: "completed", revision: 1, updatedAt: 1000, startedAt: 500, directory: "/elsewhere", branch: "wrong-branch" },
                { sessionID: "t_match", parentID: getProject().master.sessionID, description: "Main dir", agent: "explorer", state: "running", revision: 1, updatedAt: 2000, startedAt: 1000, directory: getProject().master.directory, branch: " main " },
              ],
              shells: [],
            }],
            machineName: "MacBook Pro",
            restartable: restartable(),
          })}
        />
      </div>
    </div>
  )
}

document.documentElement.dataset.theme = "dark"
render(() => <App />, document.getElementById("root"))
`

function harnessPlugin(): Plugin {
  return {
    name: "projects-v3-harness",
    enforce: "pre",
    resolveId(id) {
      if (id === virtualEntryID) return resolvedVirtualEntryID
      return undefined
    },
    load(id) {
      if (id === resolvedVirtualEntryID) return harnessSource
      return undefined
    },
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const url = (req.url ?? "").split("?")[0]
        if (url !== "/__projects-v3.html") { next(); return }
        const html = `<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"></head><body style="margin:0;height:100vh;background:var(--yc-plane-canvas);color:var(--yc-ink)"><div id="root" style="height:100vh"></div><script type="module" src="${virtualEntryID}"></script></body></html>`
        void server.transformIndexHtml(url, html).then(transformed => {
          res.statusCode = 200
          res.setHeader("Content-Type", "text/html; charset=utf-8")
          res.end(transformed)
        }, next)
      })
    },
  }
}

let cacheDir: string
let viteServer: ViteDevServer | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
let port = 0
type Page = Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>

beforeAll(async () => {
  port = await freePort()
  cacheDir = mkdtempSync(join(tmpdir(), "ycoding-projects-v3-"))
  viteServer = await createServer({
    cacheDir,
    root: webRoot,
    configFile: false,
    logLevel: "error",
    optimizeDeps: { entries: [] },
    plugins: [harnessPlugin(), solidPlugin()],
    server: { host: "127.0.0.1", port, strictPort: true },
  })
  await viteServer.listen()
  browser = await launchBrowser(executable, 1363, 936)
  const warmup = await openScenario("scenario=overview")
  await warmup.close()
}, 30_000)

afterAll(async () => {
  await browser?.close()
  await viteServer?.close()
  if (cacheDir) rmSync(cacheDir, { recursive: true, force: true })
})

async function waitFor(page: Page, expression: string, timeout = 12_000) {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(30)
  }
  throw new Error(`Timed out waiting for: ${expression}`)
}

async function openScenario(scenario: string, width = 1363, height = 936) {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/__projects-v3.html?${scenario}`)
  await waitFor(page, `!!window.__projectsV3`)
  return page
}

test("Screen 07 overview resolves matching branch, keeps session count, filters/Escape-closes search, and updates activeCount on archive", async () => {
  const page = await openScenario("scenario=overview", 1363, 936)
  try {
    await waitFor(page, `document.querySelectorAll('.project-box').length === 2`)
    expect(await page.evaluate(`document.querySelector('[data-project-id="cgrp_a"] .project-box__path').getAttribute('title')`, decodeString)).toBe("/workspace/alpha · main")
    expect(await page.evaluate(`document.querySelector('[data-project-id="cgrp_a"] .project-box__status').textContent`, decodeString)).toContain("MacBook Pro · 2 sessions")

    await page.evaluate(`document.querySelector('button[aria-label="Search projects"]').click()`)
    await waitFor(page, `!!document.querySelector('input[aria-label="Filter projects"]')`)
    expect(await page.evaluate(`document.querySelector('.projects-rail__meta').textContent`, decodeString)).toContain("2 ACTIVE")

    await page.evaluate(`document.querySelector('button[aria-label="Remove Alpha from list"]').click()`)
    await waitFor(page, `document.querySelectorAll('.project-box').length === 1`)
    expect(await page.evaluate(`document.querySelector('.projects-rail__meta').textContent`, decodeString)).toContain("1 ACTIVE")

    await page.evaluate(`(() => {
      const input = document.querySelector('input[aria-label="Filter projects"]')
      input.focus()
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
    })()`)
    await waitFor(page, `!document.querySelector('input[aria-label="Filter projects"]')`)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`, decodeString)).toBe("Search projects")

    for (const [w, h] of [[1363, 936], [950, 816], [375, 812]] as const) {
      await page.setViewport(w, h)
      await Bun.sleep(60)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1`, decodeBoolean)).toBe(true)
    }
  } finally {
    await page.close()
  }
})

test("ProjectStatus stale popover dismisses on Escape and restores focus", async () => {
  const page = await openScenario("scenario=status")
  try {
    await waitFor(page, `!!document.querySelector('button[aria-label="Project data may be stale"]')`)
    await page.evaluate(`document.querySelector('button[aria-label="Project data may be stale"]').click()`)
    await waitFor(page, `document.querySelector('.project-status__details').dataset.open === "true"`)
    await page.evaluate(`document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))`)
    await waitFor(page, `document.querySelector('.project-status__details').dataset.open === "false"`)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`, decodeString)).toBe("Project data may be stale")
  } finally {
    await page.close()
  }
})

test("ycoding-screen falls back from stale projectID and Escape cancels New project with preselected workspace", async () => {
  const page = await openScenario("scenario=overview&project=cgrp_deleted&ws=ws_1")
  try {
    await waitFor(page, `!!document.querySelector('.project-empty')`)
    await page.evaluate(`window.__projectsV3.dispatchScreen(83)`)
    await waitFor(page, `document.querySelector('h1')?.textContent.trim() === "Project Home"`)

    await page.evaluate(`window.__projectsV3.dispatchScreen(82)`)
    await waitFor(page, `!!document.querySelector('form.project-create')`)
    await page.evaluate(`[...document.querySelectorAll('[role="radio"]')].find(el => el.textContent.includes('Create a new Session')).click()`)
    await waitFor(page, `document.querySelector('#project-directory-path')?.value === "/workspace/selected"`)

    await page.evaluate(`document.querySelector('form.project-create').dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))`)
    await waitFor(page, `!document.querySelector('form.project-create')`)
  } finally {
    await page.close()
  }
})

test("ProjectHomeView spans Recorded decisions full width at 1363px and avoids horizontal overflow across widths", async () => {
  const page = await openScenario("scenario=home", 1363, 936)
  try {
    await waitFor(page, `!!document.querySelector('[data-section="decisions"]')`)
    const homeWidth = await page.evaluate(`Math.round(document.querySelector('.project-home').getBoundingClientRect().width)`, decodeNumber)
    const decisionsWidth = await page.evaluate(`Math.round(document.querySelector('[data-section="decisions"]').getBoundingClientRect().width)`, decodeNumber)
    expect(decisionsWidth).toBeGreaterThanOrEqual(homeWidth - 2)
    expect(await page.evaluate(`document.body.textContent.includes("Watch CI")`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`document.body.textContent.includes("No worker responsibilities reported.")`, decodeBoolean)).toBe(false)

    for (const [w, h] of [[1363, 936], [950, 816], [375, 812]] as const) {
      await page.setViewport(w, h)
      await Bun.sleep(60)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth + 1`, decodeBoolean)).toBe(true)
    }
  } finally {
    await page.close()
  }
})

test("a removed Project does not hide the same group ID on another machine", async () => {
  const page = await openScenario("scenario=overview")
  try {
    await page.evaluate(`document.querySelector('button[aria-label="Remove Alpha from list"]').click()`)
    await waitFor(page, `document.querySelectorAll('.project-box').length === 1`)
    await page.evaluate(`window.__projectsV3.setDeviceID("mac_b")`)
    expect(await page.evaluate(`document.querySelectorAll('.project-box').length`, decodeNumber)).toBe(2)
    expect(await page.evaluate(`document.body.textContent.includes("Restore Alpha")`, decodeBoolean)).toBe(false)
  } finally {
    await page.close()
  }
})
