import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeOptional, decodeRecord, decodeString } from "./cdp"

const port = 4483
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

const panel = `document.querySelector(".workspace__scroll .route-panel:not([inert])")`
const usage = {
  href: "/remote/usage",
  frame: `${panel}?.querySelector(".usage-page h1")`,
  content: `${panel}?.querySelector(".usage-provider") && ${panel}?.querySelector(".usage-chart svg")`,
}
const settings = {
  href: "/remote/settings",
  frame: `${panel}?.querySelector(".preferences__heading")`,
  content: `${panel}?.querySelector(".preferences__group")`,
}

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 80 && !(await ready()); attempt += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start the remote fixture server")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

describe("remote route transitions with a slow relay", () => {
  test("returning from Settings retains the visible transcript row and its offset", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setReducedMotion(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&transcriptProbe=1`)
      await until(page, `document.querySelector('[data-message-id="probe_tail"]')`)
      await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel',{deltaY:-500,bubbles:true})); root.scrollTop=400; root.dispatchEvent(new Event('scroll')); })()`)
      await until(page, `document.querySelector('[aria-label="Jump to latest"]')`)
      await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'),bounds=root.getBoundingClientRect();const row=[...root.querySelectorAll('.transcript [data-message-id]')].find(row=>row.getBoundingClientRect().top>=bounds.top&&row.getBoundingClientRect().top<bounds.bottom);window.readerAnchor={key:row.dataset.messageId,offset:row.getBoundingClientRect().top-bounds.top}; })()`)
      await openDestination(page, "settings")
      await until(page, `document.querySelector('.remote-conversation-view') === null && document.querySelector('.workspace__scroll').scrollTop===0`)
      await openDestination(page, "chat")
      await until(page, `document.querySelector('.remote-conversation-view.route-panel--active')`)
      await until(page, `document.querySelector('[data-message-id="' + window.readerAnchor.key + '"]') !== null`)
      const offset = await page.evaluate(`(() => { const root=document.querySelector('.workspace__scroll'),{key,offset}=window.readerAnchor,row=document.querySelector('[data-message-id="' + key + '"]');return row ? Math.abs(row.getBoundingClientRect().top-root.getBoundingClientRect().top-offset) : null; })()`)
      expect(typeof offset === "number" ? offset : Infinity).toBeLessThanOrEqual(1)
    } finally { await page.close() }
  }, 30_000)

  for (const route of [usage, settings]) test(`opening ${route.href} paints its frame at once and never blanks the panel`, async () => {
    const page = await requireBrowser().openPage()
    try {
      await openConversation(page, 400)
      const frames = await follow(page, route)
      const blank = frames.filter((frame) => frame.text === 0)
      expect(blank, `no frame leaves the active panel empty: ${JSON.stringify(frames.slice(0, 6))}`).toEqual([])
      expect(frames.findIndex((frame) => frame.frame), "the page frame or its skeleton paints within two frames").toBeLessThanOrEqual(1)
      expect(frames.at(-1)?.content, "the content arrives with the data").toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("returning to Usage shows staged content on the first frame and rereads once", async () => {
    const page = await requireBrowser().openPage()
    try {
      await openConversation(page, 400)
      await follow(page, usage)
      await follow(page, settings)
      await drain(page)
      const frames = await follow(page, usage)
      await Bun.sleep(900)
      expect(frames[0]?.content, `cached usage paints on the first frame: ${JSON.stringify(frames.slice(0, 3))}`).toBe(true)
      expect((await drain(page)).map((entry) => entry.operation).filter((operation) => operation.startsWith("usage."))).toEqual(["usage.dashboard"])
    } finally { await page.close() }
  }, 60_000)

  test("hovering the Usage link does not read until entry", async () => {
    const page = await requireBrowser().openPage()
    try {
      await openConversation(page, 400)
      await drain(page)
      await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
      await until(page, `document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[href="/remote/usage"]')`)
      const link = await page.evaluate(`(() => {
        const box = document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[href="/remote/usage"]').getBoundingClientRect()
        return { x: box.left + box.width / 2, y: box.top + box.height / 2 }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { x: decodeNumber(record["x"]), y: decodeNumber(record["y"]) } })
      await page.mouse("mouseMoved", link.x, link.y)
      await until(page, `document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[href="/remote/usage"]:hover')`)
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`)
      expect((await drain(page)).filter((entry) => entry.operation.startsWith("usage."))).toEqual([])
      const frames = await follow(page, usage)
      expect(frames[0]?.frame).toBe(true)
      expect((await drain(page)).map((entry) => entry.operation).filter((operation) => operation.startsWith("usage."))).toEqual(["usage.dashboard"])
    } finally { await page.close() }
  }, 60_000)

  test("a cold load shows a loading placeholder, never the New-session composer, until the session list resolves", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.injectOnNewDocument(`(() => {
        const seen = { composer: undefined, listed: undefined }
        window.coldLoad = seen
        new MutationObserver(() => {
          if (seen.listed === undefined && window.requestLog?.some((entry) => entry.operation === "session.list" && entry.input?.workspace !== undefined)) seen.listed = performance.now()
          if (seen.composer === undefined && document.querySelector(".new-session-composer")) seen.composer = performance.now()
        }).observe(document, { subtree: true, childList: true, characterData: true })
      })()`)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&latency=400`)
      await until(page, `document.querySelector(".transcript-message")`)
      const seen = await page.evaluate("window.coldLoad", (value: unknown) => { const record = decodeRecord(value); return { ...record, ...("composer" in record ? { composer: (decodeOptional(decodeNumber))(record["composer"]) } : {}), ...("listed" in record ? { listed: (decodeOptional(decodeNumber))(record["listed"]) } : {}) } })
      expect(seen.listed, "the workspace session list resolved").toBeNumber()
      expect(seen.composer ?? Infinity, "the New-session composer never painted before the session list resolved").toBeGreaterThanOrEqual(seen.listed ?? 0)
    } finally { await page.close() }
  }, 60_000)

  test("a cold load reads each resource once and the route tour reuses warmed reads", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&latency=50`)
      await until(page, `document.querySelector(".transcript-message") && window.requestLog.filter((entry) => entry.operation === "workspace.list").length >= 2 && window.requestLog.some((entry) => entry.operation === "keepAwake.get")`)
      const cold = await drain(page)
      const keys = cold.map((entry) => `${entry.operation} ${JSON.stringify(entry.input ?? null)}`)
      expect(keys.filter((key, index) => keys.indexOf(key) !== index), "no read repeats with the same input").toEqual([])
      expect(cold.map((entry) => entry.operation).filter((operation) => operation.startsWith("usage.") || operation === "keepAwake.get").sort(),
        "the idle warm-up reads keep-awake once and never reads Usage").toEqual(["keepAwake.get"])
      const tour = []
      for (const route of [usage, settings, { href: "/remote/session?session_id=ses_fixture&device_id=dev_studio", frame: `${panel}?.querySelector(".transcript-message")`, content: `${panel}?.querySelector(".transcript-message")` }, usage]) {
        await follow(page, route)
        if (route === settings) {
          await page.evaluate(`[...${panel}.querySelectorAll('.preferences__rail nav button')].find(button => button.textContent.trim() === 'Machine & pairing').click()`)
          await until(page, `${panel}?.querySelector('button[role="switch"][aria-label="Keep machine awake"]')`)
        }
        await Bun.sleep(700)
        tour.push(...await drain(page))
      }
      expect(tour.map((entry) => entry.operation).filter((operation) => operation.startsWith("usage.")),
        "Usage issues one composed read per entry").toEqual(["usage.dashboard", "usage.dashboard"])
      expect(tour.map((entry) => entry.operation).filter((operation) => operation === "workspace.list"),
        "warmed workspace reads are not read again during the tour").toEqual([])
      expect(tour.map((entry) => entry.operation).filter((operation) => operation === "keepAwake.get"),
        "opening Settings re-reads keep-awake once because the machine can change it outside the browser").toEqual(["keepAwake.get"])
      // Cold: workspace and Session open reads, the Running and recent carousel (waiting, running and idle lists), task costs,
      // team shell, subagent and interaction status reads, plus the keep-awake and workspace warm-up. The tour adds two Usage
      // reads, one keep-awake re-read and the four per-Session refreshes that re-selecting the Session runs
      // (subagents, team shell, interaction status, shell output). Both bounds sit well inside the relay's per-window budget.
      expect(cold.length, `cold requests: ${JSON.stringify(cold.map((entry) => entry.operation))}`).toBeLessThanOrEqual(35)
      expect(tour.length, `tour requests: ${JSON.stringify(tour.map((entry) => entry.operation))}`).toBeLessThanOrEqual(7)
    } finally { await page.close() }
  }, 60_000)
})

async function openConversation(page: Page, latency: number) {
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&latency=${latency}`)
  await until(page, `document.querySelector(".transcript-message")`)
}

async function openDestination(page: Page, destination: string) {
  await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
  await until(page, `document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[data-destination="${destination}"]')`)
  await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[data-destination="${destination}"]').click()`)
}

async function follow(page: Page, route: { readonly href: string; readonly frame: string; readonly content: string }) {
  await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
  await until(page, `document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[href=${JSON.stringify(route.href)}]')`)
  return page.evaluate(`(async () => {
    const link = document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[href=${JSON.stringify(route.href)}]')
    const start = performance.now()
    const frames = []
    link.click()
    for (let index = 0; index < 300; index += 1) {
      await new Promise((resolve) => requestAnimationFrame(resolve))
      const active = ${panel}
      const content = Boolean(${route.content})
      frames.push({ at: Math.round(performance.now() - start), text: active?.textContent.trim().length ?? 0, frame: Boolean(${route.frame}), content })
      if (content) break
    }
    return frames
  })()`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, at: (decodeNumber)(record["at"]), text: (decodeNumber)(record["text"]), frame: (decodeBoolean)(record["frame"]), content: (decodeBoolean)(record["content"]) } }))
}

function drain(page: Page) {
  return page.evaluate("window.requestLog.splice(0)", decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, at: (decodeNumber)(record["at"]), operation: (decodeString)(record["operation"]), ...("input" in record ? { input: ((value: unknown) => value)(record["input"]) } : {}) } }))
}

async function until(page: Page, expression: string) {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (await page.evaluate(`Boolean(${expression})`, decodeBoolean).catch(() => false)) return
    await Bun.sleep(50)
  }
  throw new Error(`Timed out waiting for ${expression}`)
}

async function ready() {
  return fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)
}

function requireBrowser() {
  if (!browser) throw new Error("Browser did not start")
  return browser
}
