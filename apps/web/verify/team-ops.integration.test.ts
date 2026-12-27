import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { fileURLToPath } from "node:url"
import { createServer, type Plugin, type ViteDevServer } from "vite"
import solidPlugin from "vite-plugin-solid"
import { launchBrowser, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"
import { freePort } from "./free-port"

const executable = process.env.YCODING_WEB_CHROME ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
const webRoot = fileURLToPath(new URL("..", import.meta.url))
const virtualEntryID = "/__team-ops-entry.tsx"
const resolvedVirtualEntryID = join(webRoot, "__team-ops-entry.tsx")

const harnessSource = `
import { createSignal } from "solid-js"
import { render } from "solid-js/web"
import "/src/styles/tokens.css"
import { TeamOpsWorkspace } from "/src/remote/ui/team-view"
import { AgentDetailView, ShellOutputView } from "/src/remote/ui/team-ops-views"

const makeData = (overrides = {}) => ({
  rootID: "ses_root",
  status: "ready",
  pageLoading: false,
  shellStatus: "ready",
  sideChats: [{ id: "ses_btw", title: "Side note", updatedAt: 5000 }],
  sideChatStatus: "ready",
  sideChatLoading: false,
  tasks: [
    {
      sessionID: "ses_arch",
      parentID: "ses_root",
      description: "Audit runtime boundaries",
      agent: "explorer",
      modelLabel: "gemini-helium",
      state: "running",
      revision: 1,
      updatedAt: 5000,
      startedAt: 1000,
      projectID: "proj_a",
      machineID: "mac_a",
      machineName: "MacBook Pro",
      directory: "~/Code/ycoding",
      branch: "main",
    },
    {
      sessionID: "ses_child_win",
      parentID: "ses_arch",
      description: "Verify Windows layout",
      agent: "worker",
      modelLabel: "gpt-5",
      state: "waiting",
      revision: 1,
      updatedAt: 6000,
      startedAt: 3000,
      projectID: "proj_a",
      machineID: "win_b",
      machineName: "Studio PC",
      directory: "D:\\\\Studio\\\\ycoding",
      branch: "main",
    },
    {
      sessionID: "ses_done",
      parentID: "ses_root",
      description: "Completed audit",
      agent: "reviewer",
      modelLabel: "gpt-5",
      state: "completed",
      revision: 2,
      updatedAt: 8000,
      startedAt: 2000,
      projectID: "proj_b",
      machineID: "win_b",
      machineName: "Studio PC",
    },
  ],
  shells: [
    {
      id: "sh_arch",
      ownerID: "ses_arch",
      command: "cargo test -p ycoding-desktop",
      status: "running",
      startedAt: 2000,
      cwd: "~/Code/ycoding",
      pid: 4242,
      projectID: "proj_a",
      machineID: "mac_a",
      machineName: "MacBook Pro",
    },
    {
      id: "sh_btw_1",
      ownerID: "ses_btw",
      command: "echo side-one",
      status: "running",
      startedAt: 2500,
      cwd: "~/Code/ycoding",
      pid: 5101,
      projectID: "proj_a",
      machineID: "mac_a",
      machineName: "MacBook Pro",
    },
    {
      id: "sh_btw_2",
      ownerID: "ses_btw",
      command: "echo side-two",
      status: "exited",
      startedAt: 2600,
      completedAt: 3000,
      exit: 0,
      cwd: "~/Code/ycoding",
      pid: 5102,
      projectID: "proj_a",
      machineID: "mac_a",
      machineName: "MacBook Pro",
    },
  ],
  ...overrides,
})

const projects = [
  { id: "cgrp_release", name: "Release group", roots: ["ses_root", "ses_master"], branch: "main" },
  { id: "proj_b", name: "Other repo", branch: "dev" },
]
const machines = [
  { id: "mac_a", name: "MacBook Pro", location: "Local · macOS" },
  { id: "win_b", name: "Studio PC", location: "Remote · Windows" },
]

function App() {
  const params = new URLSearchParams(location.search)
  const scenario = params.get("scenario") ?? "tree"
  const [data, setData] = createSignal(makeData())
  const [mode, setMode] = createSignal(scenario === "subagents" ? "subagents" : scenario === "shells" ? "shells" : "team")
  const [currentSessionID, setCurrentSessionID] = createSignal("ses_root")
  const [initialProjectID, setInitialProjectID] = createSignal(params.get("project") ?? undefined)
  const [detailTask, setDetailTask] = createSignal(data().tasks[0])
  const [shellItem, setShellItem] = createSignal(data().shells[0])
  const [shellOutput, setShellOutput] = createSignal({ loading: false, hasLoaded: true, command: "cargo test --locked", status: "running", text: "line 1\\nline 2\\n", truncated: false })
  const [shellMissing, setShellMissing] = createSignal(false)
  const [events, setEvents] = createSignal([])
  const record = (ev) => setEvents(list => [...list, ev])

  window.__teamOps = {
    setData: (next) => setData(typeof next === "function" ? next : makeData(next)),
    setMode,
    setCurrentSessionID,
    setInitialProjectID,
    setDetailTask,
    setShellItem,
    setShellOutput,
    setShellMissing,
    getEvents: () => events(),
    makeData,
  }

  if (scenario === "agent-detail") {
    return (
      <div class="op-page op-page--with-detail" style="padding:16px">
        <div class="op-page__detail">
          <AgentDetailView
            task={detailTask()}
            rootID="ses_root"
            linkedShells={[data().shells[0]]}
            projects={projects}
            machines={machines}
            now={() => 10000}
            canMessage
            canResume
            onBack={() => record("back")}
            onOpenSession={(id) => record("session:" + id)}
            onSelectShell={(id) => record("shell:" + id)}
            onSteer={async (text) => {
              record("steer:" + text)
              if (text === "boom") throw new Error("Network exploded")
              return { status: "ok" }
            }}
            onStop={async () => {
              record("stop")
              return { status: "failed", message: "Stop refused" }
            }}
            onRestart={async () => {
              record("restart")
              return { status: "ok" }
            }}
            onRemove={() => record("remove")}
          />
        </div>
      </div>
    )
  }

  if (scenario === "tail") {
    return <div style="display:grid;height:100dvh;grid-template-rows:151px minmax(0,1fr) 46px;overflow:hidden">
      <header>Shells</header>
      <div class="op-page op-page--with-detail">
        <div class="op-page__body">
          <div class="op-page__main" />
          <aside class="op-page__detail">
            <header class="op-page__detail-bar"><h2>Shell</h2><button type="button" aria-label="Close detail">×</button></header>
            <ShellOutputView shell={{ ...shellItem(), cwd: "/Users/dev/data/tasks/long-shared-prefix/private-worker/machine/Screen review" }}
              ownerLabel="Main session" projectName="Shell twelve" assignment="Shell twelve member" sessionName="Shell twelve member" machineName="Isolated Paired Mac"
              output={shellOutput()} now={() => 10000} onBack={() => record("back")} onOpenOwner={() => record("owner")} onOpenProject={() => record("project")}
              onOpenSession={() => record("session")} onLoadMore={() => record("more")} onRetry={() => record("retry")} onStop={() => record("stop")} onRemove={() => record("remove")} />
          </aside>
        </div>
      </div>
      <footer id="checkBar">Shell output</footer>
    </div>
  }

  if (scenario === "shell-output") {
    return (
      <div class="op-page op-page--with-detail" style="padding:16px">
        <div class="op-page__detail">
          <ShellOutputView
            shell={shellItem()}
            ownerLabel="explorer"
            missing={shellMissing()}
            output={shellOutput()}
            now={() => 10000}
            onBack={() => record("back")}
            onOpenOwner={() => record("owner")}
            onLoadMore={() => record("more")}
            onRetry={() => record("retry")}
            onStop={() => record("stop")}
            onRestart={(pid) => record("restart:" + pid)}
            onRemove={() => record("remove")}
          />
        </div>
      </div>
    )
  }

  return (
    <TeamOpsWorkspace
      mode={mode()}
      initialProjectID={initialProjectID()}
      leadName="Coordinator"
      data={data}
      currentSessionID={currentSessionID()}
      activeMachineID={scenario === "scope" ? "mac_a" : undefined}
      onReadDirectory={scenario === "scope" ? async id => { record("directory:" + id); return "/work/child" } : undefined}
      onReadBranch={scenario === "scope" ? async id => { record("branch:" + id); return "child/topic" } : undefined}
      connected
      now={() => 10000}
      projects={projects}
      machines={machines}
      onOpen={(id) => record("open:" + id)}
      onOpenProject={(id) => record("project:" + id)}
      onBackToWorkspace={() => record("back-workspace")}
      onCancel={async (id) => { record("cancel:" + id); return { status: "ok" } }}
      onKillShell={async (id) => { record("kill:" + id); return { status: "ok" } }}
      onMessageSubagent={async (id, text) => { record("msg:" + id + ":" + text); return { status: "ok" } }}
      onResumeSubagent={async (id) => { record("resume:" + id); return { status: "ok" } }}
      onRemoveSubagent={async (id) => { record("rm-task:" + id); return { status: "ok" } }}
      onRestoreSubagent={async (id) => { record("restore-task:" + id); return { status: "ok" } }}
      onRemoveShell={async (id) => { record("rm-shell:" + id); return { status: "ok" } }}
      onRestoreShell={async (id) => { record("restore-shell:" + id); return { status: "ok" } }}
      onRestartShell={async (id, pid) => { record("restart-shell:" + id + ":" + pid); return { status: "ok" } }}
      onViewShell={async () => ({ text: "ok\\n", cursor: 3, size: 3, truncated: false, status: "running", command: "cargo test -p ycoding-desktop" })}
    />
  )
}

document.documentElement.dataset.theme = "dark"
render(() => <App />, document.getElementById("root"))
`

function harnessPlugin(): Plugin {
  return {
    name: "team-ops-harness",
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
        if (url !== "/__team-ops.html") { next(); return }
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
  cacheDir = mkdtempSync(join(tmpdir(), "ycoding-team-ops-"))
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
  const warmup = await openScenario("scenario=tree")
  await warmup.close()
}, 30_000)

afterAll(async () => {
  await browser?.close()
  await viteServer?.close()
  if (cacheDir) rmSync(cacheDir, { recursive: true, force: true })
})

async function waitFor(page: Page, expression: string, timeout = 8_000) {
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
  await page.navigate(`http://127.0.0.1:${port}/__team-ops.html?${scenario}`)
  await waitFor(page, `!!window.__teamOps`, 12_000)
  return page
}

test("child collapse/expand toggles DOM children and forces collapsed parent open when filtered descendant matches", async () => {
  const page = await openScenario("scenario=tree&project=cgrp_release")
  try {
    await waitFor(page, `document.querySelectorAll('[data-task-id="ses_arch"]').length === 1`)
    expect(await page.evaluate(`document.querySelectorAll('[data-owner-id="ses_btw"]').length`, decodeNumber)).toBe(1)
    expect(await page.evaluate(`!!document.querySelector('[data-task-id="ses_child_win"]')`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`!!document.querySelector('[data-shell-id="sh_arch"]')`, decodeBoolean)).toBe(true)

    await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] [data-control="toggle-children"]').click()`)
    await waitFor(page, `!document.querySelector('[data-task-id="ses_child_win"]')`)
    expect(await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] [data-control="toggle-children"]').getAttribute('aria-expanded')`, decodeString)).toBe("false")
    expect(await page.evaluate(`!document.querySelector('[data-shell-id="sh_arch"]')`, decodeBoolean)).toBe(true)

    // Filter machine to Studio PC (win_b) which only matches descendant ses_child_win
    await page.evaluate(`document.querySelector('[data-control="machine-filter"] .team-ops__filter-btn').click()`)
    await waitFor(page, `!!document.querySelector('[data-control="machine-filter"] [role="menu"]')`)
    await page.evaluate(`[...document.querySelectorAll('[role="menuitemradio"]')].find(el => el.textContent.includes('Studio PC')).click()`)
    await waitFor(page, `!!document.querySelector('[data-task-id="ses_child_win"]')`)
    expect(await page.evaluate(`document.querySelector('[data-task-id="ses_arch"]').dataset.context`, decodeString)).toBe("true")
    expect(await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] [data-control="toggle-children"]').disabled`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] [data-control="toggle-children"]').getAttribute('aria-expanded')`, decodeString)).toBe("true")

    // Project-scoped filter stayed preserved while machine changed
    expect(await page.evaluate(`document.querySelector('[data-control="project-filter"] .team-ops__filter-btn').textContent.trim()`, decodeString)).toBe("Release group")

    // Clear machine back to All machines: ses_arch returns to its collapsed state
    await page.evaluate(`document.querySelector('[data-control="machine-filter"] .team-ops__filter-btn').click()`)
    await waitFor(page, `!!document.querySelector('[data-control="machine-filter"] [role="menu"]')`)
    await page.evaluate(`[...document.querySelectorAll('[role="menuitemradio"]')].find(el => el.textContent.includes('All machines')).click()`)
    await waitFor(page, `!document.querySelector('[data-task-id="ses_child_win"]')`)

    // Expand manually again
    await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] [data-control="toggle-children"]').click()`)
    await waitFor(page, `!!document.querySelector('[data-task-id="ses_child_win"]')`)
    expect(await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] [data-control="toggle-children"]').getAttribute('aria-expanded')`, decodeString)).toBe("true")
  } finally {
    await page.close()
  }
})

test("Subagents mode suppresses empty state while loading or errored, then reveals rows when ready", async () => {
  const page = await openScenario("scenario=subagents")
  try {
    await page.evaluate(`window.__teamOps.setData({ status: "loading", tasks: [] })`)
    await waitFor(page, `document.body.textContent.includes("Loading subagents")`)
    expect(await page.evaluate(`document.body.textContent.includes("No subagents reported.")`, decodeBoolean)).toBe(false)
    expect(await page.evaluate(`document.body.textContent.includes("No tasks match these filters.")`, decodeBoolean)).toBe(false)

    await page.evaluate(`window.__teamOps.setData({ status: "error", tasks: [] })`)
    await waitFor(page, `document.body.textContent.includes("Subagents unavailable.")`)
    expect(await page.evaluate(`document.body.textContent.includes("No subagents reported.")`, decodeBoolean)).toBe(false)

    await page.evaluate(`window.__teamOps.setData({ status: "ready", tasks: [] })`)
    await waitFor(page, `document.body.textContent.includes("No subagents reported.")`)
    expect(await page.evaluate(`document.body.textContent.includes("Clear filters")`, decodeBoolean)).toBe(false)

    await page.evaluate(`window.__teamOps.setData(window.__teamOps.makeData())`)
    await waitFor(page, `document.querySelectorAll('[data-task-id]').length === 3`)
  } finally {
    await page.close()
  }
})

test("keyboard navigation wraps filter menus, closes on Escape, and returns focus from detail pane", async () => {
  const page = await openScenario("scenario=tree")
  try {
    await waitFor(page, `!!document.querySelector('[data-control="machine-filter"] .team-ops__filter-btn')`)
    await page.evaluate(`document.querySelector('[data-control="machine-filter"] .team-ops__filter-btn').click()`)
    await waitFor(page, `!!document.querySelector('[data-control="machine-filter"] [role="menu"]')`)

    // Move focus to toggle button and press ArrowUp -> wraps to last menuitemradio (Studio PC)
    await page.evaluate(`(() => {
      const btn = document.querySelector('[data-control="machine-filter"] .team-ops__filter-btn')
      btn.focus()
      btn.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true, cancelable: true }))
    })()`)
    expect(await page.evaluate(`document.activeElement.textContent.trim()`, decodeString)).toContain("Studio PC")

    // ArrowDown wraps back to first (All machines)
    await page.evaluate(`document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true }))`)
    expect(await page.evaluate(`document.activeElement.textContent.trim()`, decodeString)).toBe("All machines")

    // Escape closes menu and returns focus to the filter toggle
    await page.evaluate(`document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))`)
    await waitFor(page, `!document.querySelector('[data-control="machine-filter"] [role="menu"]')`)
    expect(await page.evaluate(`document.activeElement === document.querySelector('[data-control="machine-filter"] .team-ops__filter-btn')`, decodeBoolean)).toBe(true)

    // Open Agent detail from row hit button, then Escape closes detail and returns focus to row hit button
    await page.evaluate(`(() => {
      const hit = document.querySelector('[data-task-id="ses_arch"] .team-ops__hit')
      hit.focus()
      hit.click()
    })()`)
    await waitFor(page, `!!document.querySelector('.op-page__detail [data-detail="agent"]')`)
    await page.evaluate(`document.querySelector('.op-page__detail').dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))`)
    await waitFor(page, `!document.querySelector('.op-page__detail')`)
    expect(await page.evaluate(`document.activeElement === document.querySelector('[data-task-id="ses_arch"] .team-ops__hit')`, decodeBoolean)).toBe(true)
  } finally {
    await page.close()
  }
})

test("AgentDetailView resets draft/status on execution restart and catches rejected actions without stale leakage", async () => {
  const page = await openScenario("scenario=agent-detail")
  try {
    await waitFor(page, `!!document.querySelector('[data-detail="agent"] input')`)
    await page.evaluate(`(() => {
      const input = document.querySelector('[data-detail="agent"] input')
      input.value = "boom"
      input.dispatchEvent(new InputEvent("input", { bubbles: true }))
      input.form.requestSubmit()
    })()`)
    await waitFor(page, `document.body.textContent.includes("Network exploded")`)

    // Restart task with new startedAt (execution identity change)
    await page.evaluate(`window.__teamOps.setDetailTask({ ...window.__teamOps.makeData().tasks[0], startedAt: 9999 })`)
    await waitFor(page, `!document.body.textContent.includes("Network exploded")`)
    expect(await page.evaluate(`document.querySelector('[data-detail="agent"] input').value`, decodeString)).toBe("")
  } finally {
    await page.close()
  }
})

test("work facts load only for the inspected local child and disappear on selecting a foreign execution", async () => {
  const page = await openScenario("scenario=scope", 950, 816)
  try {
    await page.evaluate(`window.__teamOps.setData(data => ({ ...data, tasks: data.tasks.map(task => ({ ...task, directory: undefined, branch: undefined })) }))`)
    await waitFor(page, `!!document.querySelector('[data-task-id="ses_arch"] .team-ops__hit')`)
    expect(await page.evaluate(`window.__teamOps.getEvents().length`, decodeNumber)).toBe(0)
    await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] .team-ops__hit').click()`)
    const value = (label: string) => `[...document.querySelectorAll('[data-detail="agent"] dt')].find(dt => dt.textContent === "${label}")?.nextElementSibling.textContent`
    await waitFor(page, `${value("Location")} === "/work/child" && ${value("Branch")} === "child/topic"`)
    expect(await page.evaluate(`document.querySelector('[data-detail="agent"] dd[title="/work/child"]').getAttribute("aria-label")`, decodeString)).toBe("/work/child")
    await page.evaluate(`document.querySelector('[data-task-id="ses_done"] .team-ops__hit').click()`)
    await waitFor(page, `${value("Location")} === "Not reported by this machine" && ${value("Branch")} === "Not reported by this machine"`)
    expect(await page.evaluate(`window.__teamOps.getEvents().sort().join(",")`, decodeString)).toBe("branch:ses_arch,directory:ses_arch")
  } finally {
    await page.close()
  }
})

test("TeamOpsWorkspace clears selection and filters on root scope switch and marks stale restarted detail", async () => {
  const page = await openScenario("scenario=tree&project=cgrp_release")
  try {
    await waitFor(page, `!!document.querySelector('[data-task-id="ses_arch"] .team-ops__hit')`)
    await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] .team-ops__hit').click()`)
    await waitFor(page, `!!document.querySelector('[data-detail="agent"]')`)

    // Restart ses_arch in place with a new startedAt -> detail must refuse stale execution
    await page.evaluate(`(() => {
      const next = window.__teamOps.makeData()
      next.tasks[0] = { ...next.tasks[0], startedAt: 9500 }
      window.__teamOps.setData(next)
    })()`)
    await waitFor(page, `document.body.textContent.includes("The execution changed. Select it again.")`)

    // Switch root scope -> detail closes cleanly
    await page.evaluate(`(() => {
      const next = window.__teamOps.makeData({ rootID: "ses_other_root" })
      next.tasks = next.tasks.map(t => ({ ...t, parentID: "ses_other_root" }))
      window.__teamOps.setData(next)
      window.__teamOps.setCurrentSessionID("ses_other_root")
    })()`)
    await waitFor(page, `!document.querySelector('.op-page__detail')`)
  } finally {
    await page.close()
  }
})

test("completed agent detail closes through its visible pane control and returns to the same completed row", async () => {
  const page = await openScenario("scenario=subagents", 375, 812)
  try {
    const hit = `document.querySelector('[data-task-id="ses_done"] .team-ops__hit')`
    await page.evaluate(`${hit}.focus(); ${hit}.click()`)
    await waitFor(page, `document.querySelector('[data-detail="agent"]')?.textContent.includes("Completed audit")`)
    const close = `document.querySelector('.op-page__detail button[aria-label="Close detail"]')`
    expect(await page.evaluate(`${close}.getClientRects().length`, decodeNumber)).toBe(1)
    await page.evaluate(`${close}.click()`)
    await waitFor(page, `!document.querySelector('.op-page__detail') && document.activeElement === ${hit}`)
  } finally {
    await page.close()
  }
}, 60_000)

test("Shell output follows a complete final line above review and preserves scrollback and owner controls", async () => {
  const page = await openScenario("scenario=tail", 950, 816)
  const text = (lines: number) => `window.__teamOps.setShellOutput(current => ({ ...current, text: Array.from({length:${lines}}, (_, i) => String(i + 1)).join("\\n") + "\\n" }))`
  const visible = (last: number) => `(() => {
    const log = document.querySelector('pre.team-ops__logs')
    const node = log?.firstChild
    if (!node?.textContent.trimEnd().endsWith("${last}")) return false
    const range = document.createRange()
    const end = node.textContent.trimEnd().length
    range.setStart(node, end - String(${last}).length)
    range.setEnd(node, end)
    const line = range.getBoundingClientRect()
    const clip = log.getBoundingClientRect()
    const footer = document.querySelector('#checkBar').getBoundingClientRect()
    return line.height > 0 && line.top >= clip.top && line.bottom <= Math.min(clip.bottom, footer.top) &&
      log.contains(document.elementFromPoint(line.left + 1, line.bottom - 1))
  })()`
  try {
    for (const [width, height] of [[950, 816], [1363, 936], [375, 812]] as const) {
      await page.setViewport(width, height)
      await page.evaluate(text(4000))
      await page.evaluate(`document.querySelector('.team-ops__more').open = true; document.querySelector('.op-page__detail').scrollTop = 0`)
      const log = `document.querySelector('pre.team-ops__logs')`
      await page.evaluate(`${log}.scrollTop = 50; ${log}.dispatchEvent(new Event('scroll'))`)
      await page.evaluate(text(4001))
      expect(await page.evaluate(`${log}.scrollTop`, decodeNumber)).toBe(50)
      await page.evaluate(`document.querySelector('.team-ops__output-heading button').click()`)
      await waitFor(page, visible(4001))
      await page.evaluate(text(4002))
      await waitFor(page, visible(4002))
      await page.evaluate(`document.querySelector('.team-ops__more').open = false; document.querySelector('.op-page__detail').scrollTop = 0`)
      await waitFor(page, `(() => {
        const top = document.querySelector('.op-page__detail-bar').getBoundingClientRect().bottom
        const bottom = document.querySelector('#checkBar').getBoundingClientRect().top
        const buttons = [...document.querySelectorAll('.team-ops__info .team-ops__inline-link, .team-ops__ctrl button')]
        return buttons.length === 5 && buttons.every(button => {
          const r = button.getBoundingClientRect()
          return r.top >= top && r.bottom <= bottom && button.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
        })
      })()`)
      expect(await page.evaluate(`document.querySelector('.op-page__detail').scrollWidth <= document.querySelector('.op-page__detail').clientWidth + 1`, decodeBoolean)).toBe(true)
    }
  } finally {
    await page.close()
  }
}, 60_000)

test("ShellOutputView syncs avatar state and heading to effective output status and command", async () => {
  const page = await openScenario("scenario=shell-output")
  try {
    await waitFor(page, `!!document.querySelector('[data-detail="shell"]')`)
    await page.evaluate(`(() => {
      window.__teamOps.setShellMissing(true)
      window.__teamOps.setShellOutput({ loading: false, hasLoaded: true, command: "cargo test --locked", status: "timeout", text: "timed out", truncated: false })
    })()`)
    await waitFor(page, `document.querySelector('[data-detail="shell"] h3').textContent.trim() === "cargo test --locked"`)
    expect(await page.evaluate(`document.querySelector('[data-detail="shell"] .team-ops__avatar').dataset.tone`, decodeString)).toBe("danger")
    expect(await page.evaluate(`document.querySelector('[data-detail="shell"] .team-ops__avatar-dot').dataset.state`, decodeString)).toBe("timeout")
    expect(await page.evaluate(`document.querySelector('[data-detail="shell"] .team-view__button--danger')?.disabled ?? true`, decodeBoolean)).toBe(true)
  } finally {
    await page.close()
  }
})

test("rendered Team tree geometry matches v3 at 1363x936 and 375x812 with zero horizontal overflow", async () => {
  const wide = await openScenario("scenario=tree", 1363, 936)
  try {
    await waitFor(wide, `!!document.querySelector('.team-ops__child-node')`)
    const metrics = await wide.evaluate(`(() => {
      const child = document.querySelector('.team-ops__child-node')
      const before = getComputedStyle(child, '::before')
      const after = getComputedStyle(child, '::after')
      const row = document.querySelector('.team-ops__tree-node .team-ops__row')
      const avatar = document.querySelector('.team-ops__tree-node .team-ops__avatar')
      return {
        overflowX: document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
        afterTop: after.top,
        beforeH: before.height,
        childMarginLeft: getComputedStyle(child).marginLeft,
        avatarW: Math.round(avatar.getBoundingClientRect().width),
        rowH: Math.round(row.getBoundingClientRect().height),
      }
    })()`, (v) => {
      const r = decodeRecord(v)
      return {
        overflowX: decodeBoolean(r["overflowX"]),
        afterTop: decodeString(r["afterTop"]),
        beforeH: decodeString(r["beforeH"]),
        childMarginLeft: decodeString(r["childMarginLeft"]),
        avatarW: decodeNumber(r["avatarW"]),
        rowH: decodeNumber(r["rowH"]),
      }
    })
    expect(metrics.overflowX).toBe(false)
    expect(metrics.afterTop).toBe("50px")
    expect(metrics.childMarginLeft).toBe("54px")
    expect(metrics.avatarW).toBe(38)
    expect(metrics.rowH).toBeGreaterThanOrEqual(95)
  } finally {
    await wide.close()
  }

  const narrow = await openScenario("scenario=tree", 375, 812)
  try {
    await waitFor(narrow, `!!document.querySelector('.team-ops__child-node')`)
    const metrics = await narrow.evaluate(`(() => {
      const child = document.querySelector('.team-ops__child-node')
      const after = getComputedStyle(child, '::after')
      const avatar = document.querySelector('.team-ops__tree-node .team-ops__avatar')
      return {
        overflowX: document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
        afterTop: after.top,
        childMarginLeft: getComputedStyle(child).marginLeft,
        avatarW: Math.round(avatar.getBoundingClientRect().width),
      }
    })()`, (v) => {
      const r = decodeRecord(v)
      return {
        overflowX: decodeBoolean(r["overflowX"]),
        afterTop: decodeString(r["afterTop"]),
        childMarginLeft: decodeString(r["childMarginLeft"]),
        avatarW: decodeNumber(r["avatarW"]),
      }
    })
    expect(metrics.overflowX).toBe(false)
    expect(metrics.afterTop).toBe("29px")
    expect(metrics.childMarginLeft).toBe("27px")
    expect(metrics.avatarW).toBe(25)
  } finally {
    await narrow.close()
  }
})

test("a filtered Team never expands to a different project and detail uses the same group as its row", async () => {
  const page = await openScenario("scenario=tree&project=cgrp_release")
  try {
    await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] .team-ops__hit').click()`)
    expect(await page.evaluate(`document.querySelector('[data-detail="agent"] .team-ops__inline-link').textContent.trim()`, decodeString)).toBe("Release group")
    await page.evaluate(`document.querySelector('[data-detail="agent"] .team-ops__inline-link').click()`)
    expect(await page.evaluate(`window.__teamOps.getEvents().join()`, decodeString)).toBe("project:cgrp_release")
    await page.evaluate(`window.__teamOps.setInitialProjectID('cgrp_elsewhere')`)
    expect(await page.evaluate(`document.querySelectorAll('[data-task-id],[data-shell-id],[data-detail]').length`, decodeNumber)).toBe(0)
    expect(await page.evaluate(`document.querySelector('[data-control="project-filter"] button').textContent.trim()`, decodeString)).toBe("cgrp_elsewhere")
  } finally {
    await page.close()
  }
})

test("keyboard movement follows visible owner and process rows without sending task commands", async () => {
  const page = await openScenario("scenario=tree")
  try {
    await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] .team-ops__hit').focus()`)
    const key = (value: string) => page.evaluate(`document.activeElement.dispatchEvent(new KeyboardEvent("keydown",{key:${JSON.stringify(value)},bubbles:true,cancelable:true}))`)
    await key("ArrowDown")
    expect(await page.evaluate(`document.activeElement.closest('[data-shell-id]')?.dataset.shellId ?? ''`, decodeString)).toBe("sh_arch")
    await key("ArrowUp")
    expect(await page.evaluate(`document.activeElement.closest('[data-task-id]')?.dataset.taskId ?? ''`, decodeString)).toBe("ses_arch")
    await key("End")
    expect(await page.evaluate(`document.activeElement === [...document.querySelectorAll('.team-ops__hit')].at(-1)`, decodeBoolean)).toBe(true)
    await key("Home")
    expect(await page.evaluate(`document.activeElement === document.querySelector('.team-ops__hit')`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`window.__teamOps.getEvents().length`, decodeNumber)).toBe(0)
  } finally {
    await page.close()
  }
})

test("a stopped owner cannot be removed while its shell is running", async () => {
  const page = await openScenario("scenario=subagents")
  try {
    await page.evaluate(`window.__teamOps.setData(current => ({...current, tasks: current.tasks.map(item => item.sessionID === 'ses_arch' ? {...item, state: 'completed'} : item)}))`)
    await page.evaluate(`document.querySelector('[data-task-id="ses_arch"] .team-ops__hit').click()`)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-detail="agent"] button')].find(b => b.textContent.trim() === 'Remove').disabled`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`window.__teamOps.getEvents().length`, decodeNumber)).toBe(0)
  } finally {
    await page.close()
  }
})
