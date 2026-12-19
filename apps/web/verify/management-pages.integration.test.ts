import { afterAll, beforeAll, expect, test } from "bun:test"
import { sessionPage } from "../test/session-pages"
import { startRelayDouble } from "../test/relay-double"
import { decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

const PAGES = [
  [101, "overview", "System overview"],
  [102, "providers", "Provider registry"],
  [103, "accounts", "Provider accounts"],
  [104, "mcp", "MCP servers"],
  [105, "skills", "Skills"],
  [106, "plugins", "Plugins"],
  [107, "dots", "Dots"],
  [108, "browser", "Browser targets"],
  [109, "machines", "Machine manager"],
  [110, "diagnostics", "Runtime diagnostics"],
  [111, "updates", "Updates"],
] as const

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 120; i++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

const until = async (page: Page, expression: string, label: string, attempts = 240) => {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

test("all 11 management screens (101-111) render distinct subpages via #screen/N and #settings/<slug> with v3 geometry", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#screen/101`)
    await until(page, `document.querySelector('[data-management-page="101"]') !== null`, "management page 101")

    const railCount = await page.evaluate(`(() => {
      const headings = [...document.querySelectorAll('.preferences__rail nav h3')]
      const mgHeading = headings.find(h => h.textContent?.trim() === 'Management')
      if (!mgHeading) return 0
      let count = 0
      let node = mgHeading.nextElementSibling
      while (node && node.tagName === 'BUTTON') { count += 1; node = node.nextElementSibling }
      return count
    })()`, decodeNumber)
    expect(railCount).toBe(11)

    for (const [id, slug, title] of PAGES) {
      await page.evaluate(`location.hash = ${JSON.stringify(`#screen/${id}`)}`)
      await until(page, `document.querySelector('[data-management-page="${id}"]') !== null && document.querySelector('.preferences__heading > h1')?.textContent?.trim() === ${JSON.stringify(title)}`, `management screen ${id}`)
      const state = await page.evaluate(`(() => {
        const scroll = document.querySelector('.workspace__scroll')
        const scrollStyle = getComputedStyle(scroll)
        return {
          hash: location.hash,
          title: document.querySelector('.preferences__heading > h1')?.textContent?.trim() ?? '',
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
          flush: scrollStyle.padding === '0px' && scrollStyle.overflowY === 'hidden',
          activeNav: document.querySelector('.preferences__rail button[aria-current="page"]')?.textContent?.trim() ?? '',
        }
      })()`, (value) => {
        const row = decodeRecord(value)
        return {
          hash: decodeString(row.hash),
          title: decodeString(row.title),
          overflow: decodeBoolean(row.overflow),
          flush: decodeBoolean(row.flush),
          activeNav: decodeString(row.activeNav),
        }
      })
      expect(state.hash).toBe(`#screen/${id}`)
      expect(state.title).toBe(title)
      expect(state.activeNav).toBe(title)
      expect(state.overflow).toBe(false)
      expect(state.flush).toBe(true)

      await page.evaluate(`location.hash = ${JSON.stringify(`#settings/${slug}`)}`)
      await until(page, `location.hash === ${JSON.stringify(`#settings/${slug}`)} && document.querySelector('[data-management-page="${id}"]') !== null`, `slug #settings/${slug}`)
    }

    const mutations = await page.evaluate(`(window.requestLog ?? []).map(entry => entry.operation).filter(op =>
      ['provider.auth.key', 'provider.auth.begin', 'provider.auth.cancel', 'provider.auth.complete', 'provider.auth.refresh', 'dots.set', 'dots.attach', 'dots.detach'].includes(op)
    )`, decodeArray(decodeString))
    expect(mutations).toEqual([])
  } finally {
    await page.close()
  }
}, 60_000)

test("management overview navigates, rail search finds management pages, and light/narrow layouts stay clean", async () => {
  const page = await browser.openPage()
  try {
    await page.setColorScheme("light")
    await page.setViewport(1363, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/overview`)
    await until(page, `document.querySelector('[data-management-page="101"]') !== null`, "overview light")

    await page.evaluate(`[...document.querySelectorAll('[data-management-page="101"] .mg-card')].find(btn => btn.textContent?.includes('Browser targets'))?.click()`)
    await until(page, `document.querySelector('[data-management-page="108"]') !== null && location.hash === '#settings/browser'`, "navigation from overview to browser targets")

    await page.evaluate(`(() => {
      const input = document.querySelector('.preferences__rail input[type="search"]')
      input.value = 'rollback'
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })()`)
    await until(page, `document.querySelectorAll('.preferences__rail nav button').length === 1`, "rail search for rollback")
    expect(await page.evaluate(`document.querySelector('.preferences__rail nav button')?.textContent?.trim()`, decodeString)).toBe("Updates")

    await page.evaluate(`document.querySelector('.preferences__rail nav button')?.click()`)
    await until(page, `document.querySelector('[data-management-page="111"]') !== null && location.hash === '#settings/updates'`, "Updates page from search")

    await page.setViewport(390, 700)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/machines`)
    await until(page, `document.querySelector('[data-management-page="109"]') !== null && document.querySelector('#machine-settings') !== null && document.querySelector('#device-settings') !== null`, "Machine manager at 390px")
    expect(await page.evaluate(`document.documentElement.scrollWidth > document.documentElement.clientWidth`, decodeBoolean)).toBe(false)

    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/diagnostics`)
    await until(page, `document.querySelector('[data-management-page="110"]') !== null && document.querySelector('#latency-settings') !== null`, "Runtime diagnostics at 390px")
    expect(await page.evaluate(`document.documentElement.scrollWidth > document.documentElement.clientWidth`, decodeBoolean)).toBe(false)
  } finally {
    await page.close()
  }
}, 45_000)

test("Dots opens the exact session ID via shell onOpenSession, Diagnostics calls monitoring.get and incident.report, and catalog pages explain where to manage local resources", async () => {
  const now = Date.now()
  const dotsTargetID = "ses_dots_target"
  const relay = await startRelayDouble({
    handler: (request) => {
      if (request.operation === "workspace.list") {
        return { ok: true, value: { data: [{ id: "wsp_mg", name: "Mgmt", projectID: "prj_mg", directory: "/workspace/mgmt" }] } }
      }
      if (request.operation === "session.status") {
        return { ok: true, value: { running: [], attention: [] } }
      }
      if (request.operation === "session.list") {
        return {
          ok: true,
          value: sessionPage([
            {
              id: dotsTargetID,
              title: "Dots exact navigation target",
              projectID: "prj_mg",
              location: { directory: "/workspace/mgmt" },
              cost: 0,
              tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
              time: { created: now - 60_000, updated: now - 10_000, active: now - 10_000 },
              origin: "dots-executor",
            },
          ], request.input, new Set(), new Set()),
        }
      }
      return "default"
    },
  })
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    const relayParam = encodeURIComponent(relay.wsURL("dev_studio"))
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings&noSelection=1&relaySessions=1&relay=${relayParam}#screen/104`)
    for (const [id, guidance] of [[104, "add or disconnect an MCP server"], [105, "installed skills"], [106, "installed plugins"]] as const) {
      if (id !== 104) await page.evaluate(`location.hash = '#screen/${id}'`)
      const panel = `document.querySelector('[data-management-page="${id}"]')`
      await until(page, `${panel} !== null`, `catalog ${id}`)
      const copy = await page.evaluate(`${panel}.innerText`, decodeString)
      expect(copy).not.toMatch(/LOCAL_CLIENT|REMOTE_CLIENT|protocol\/ycoding|\d{4} (?:mcp|skill|plugin)\./)
      expect(copy).toContain(guidance)
    }

    await page.evaluate(`location.hash = '#screen/110'`)
    await until(page, `document.querySelector('[data-management-page="110"]')?.textContent?.includes('openai/gpt-6') === true && document.querySelector('[data-management-page="110"]')?.textContent?.includes('The machine returned unreadable monitoring data.') === true`, "monitoring.get fail-closed and incident.report on screen 110")
    expect(await page.evaluate(`document.querySelector('[data-management-page="110"]')?.textContent?.includes('2 fallback · 1 escalated · 0 rejected') === true`, decodeBoolean)).toBe(true)

    await page.evaluate(`location.hash = '#screen/107'`)
    await until(page, `document.querySelector('[data-management-page="107"] [data-session-id="${dotsTargetID}"]') !== null`, "Dots-origin session row")
    await page.evaluate(`document.querySelector('[data-management-page="107"] [data-session-id="${dotsTargetID}"]').click()`)
    await until(page, `location.pathname === '/remote/session' && new URLSearchParams(location.search).get('session_id') === '${dotsTargetID}'`, "exact Dots session navigation")
  } finally {
    await page.close()
    await relay.stop()
  }
}, 45_000)
