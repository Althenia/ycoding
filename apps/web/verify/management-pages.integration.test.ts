import { afterAll, beforeAll, expect, test } from "bun:test"
import { sessionPage } from "../test/session-pages"
import { startRelayDouble } from "../test/relay-double"
import { decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"
import { element, idle, input, named, screen, tap, typeText } from "./phone-connected-actions"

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
  const warm = await browser.openPage()
  try {
    await warm.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/appearance`)
    await until(warm, `!!document.querySelector('.preferences__themes')`, "settings fixture startup", 800)
  } finally { await warm.close() }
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
      await until(page, `document.querySelector('[data-management-page="${id}"]') !== null && document.querySelector('.preferences__heading h1')?.textContent?.trim() === ${JSON.stringify(title)}`, `management screen ${id}`)
      const state = await page.evaluate(`(() => {
        const scroll = document.querySelector('.workspace__scroll')
        const scrollStyle = getComputedStyle(scroll)
        return {
          hash: location.hash,
          title: document.querySelector('.preferences__heading h1')?.textContent?.trim() ?? '',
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

test("management overview (#101) and skills/plugins (#105/#106) preserve vertical geometry, stacked selection, loaded landscape, and zero narrow overflow", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1363, 936)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/overview`)
    await until(page, `document.querySelector('[data-management-page="101"] [aria-label="Management tools"] button') !== null`, "overview manage list")

    const overview = await page.evaluate(`(async () => {
      const root = document.querySelector('[data-management-page="101"]')
      const art = root.querySelector('.mg-band .focus-scenery__mountains')
      const artRect = art ? art.getBoundingClientRect() : null
      const items = [...root.querySelectorAll('[aria-label="Management tools"] button')].map((el) => el.getBoundingClientRect())
      const vertical = items.length >= 2 && items.every((r, i) => i === 0 || (r.top >= items[i - 1].bottom - 1 && Math.abs(r.left - items[0].left) <= 2))
      return {
        artWidth: artRect ? artRect.width : 0,
        artHeight: artRect ? artRect.height : 0,
        hasRidge: art?.querySelectorAll('path').length > 0,
        count: items.length,
        vertical,
        overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
      }
    })()`, (value) => {
      const row = decodeRecord(value)
      return {
        artWidth: decodeNumber(row.artWidth),
        artHeight: decodeNumber(row.artHeight),
        hasRidge: decodeBoolean(row.hasRidge),
        count: decodeNumber(row.count),
        vertical: decodeBoolean(row.vertical),
        overflow: decodeBoolean(row.overflow),
      }
    })
    expect(overview.artWidth).toBeGreaterThan(200)
    expect(overview.artHeight).toBeGreaterThanOrEqual(80)
    expect(overview.hasRidge).toBe(true)
    expect(overview.count).toBeGreaterThanOrEqual(2)
    expect(overview.vertical).toBe(true)
    expect(overview.overflow).toBe(false)

    await page.setViewport(375, 812)
    expect(await page.evaluate(`document.documentElement.scrollWidth > document.documentElement.clientWidth`, decodeBoolean)).toBe(false)

    for (const [id, slug, listLabel, detailLabel] of [
      [105, "skills", "Installed skills", "Selected skill details"],
      [106, "plugins", "Installed plugins", "Selected plugin details"],
    ] as const) {
      await page.setViewport(1363, 936)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/${slug}`)
      await until(page, `document.querySelector('[data-management-page="${id}"] [role="list"][aria-label="${listLabel}"] button') !== null`, `management page ${id} settled`)

      const geom = await page.evaluate(`(() => {
        const root = document.querySelector('[data-management-page="${id}"]')
        const search = root.querySelector('input[type="search"]')
        const rootRect = root.getBoundingClientRect()
        const searchRect = search ? search.getBoundingClientRect() : null
        const list = root.querySelector('[role="list"][aria-label="${listLabel}"]')
        const detail = root.querySelector('section[aria-label="${detailLabel}"]')
        const footer = root.querySelector('footer, .mg-footer')
        const rows = list ? [...list.querySelectorAll('button')] : []
        const rects = rows.map((el) => el.getBoundingClientRect())
        const vertical = rects.every((r, i) => i === 0 || (r.top >= rects[i - 1].bottom - 1 && Math.abs(r.left - rects[0].left) <= 2))
        const minRowH = rects.length > 0 ? Math.min(...rects.map((r) => r.height)) : 0
        const listRect = list ? list.getBoundingClientRect() : null
        const detailRect = detail ? detail.getBoundingClientRect() : null
        const initialTitle = detail?.querySelector('h2')?.textContent?.trim() ?? ''
        detail?.querySelectorAll('details').forEach(more => { more.open = true }); const initialDetailText = detail?.innerText ?? ''
        const listText = list?.innerText ?? ''
        let changedTitle = initialTitle
        let secondPressed = false
        if (rows.length >= 2) {
          rows[1].click()
          changedTitle = root.querySelector('section[aria-label="${detailLabel}"] h2')?.textContent?.trim() ?? ''
          secondPressed = rows[1].getAttribute('aria-pressed') === 'true'
          rows[0].click()
        }
        const detailButtons = detail ? [...detail.querySelectorAll('button')].map((b) => b.textContent?.trim() ?? '') : []
        const noteText = [...root.querySelectorAll('.mg-note')].map((n) => n.textContent?.trim() ?? '').join(' ')
        return {
          fullWidthSearch: searchRect !== null && searchRect.width >= rootRect.width - 2,
          rowCount: rows.length,
          vertical,
          minRowH,
          stacked: listRect !== null && detailRect !== null && detailRect.top >= listRect.bottom - 1,
          hasFooter: footer !== null,
          selectionUpdated: rows.length >= 2 && changedTitle !== initialTitle && secondPressed,
          initialDetailText,
          listText,
          detailButtons,
          noteText,
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
        }
      })()`, (value) => {
        const row = decodeRecord(value)
        return {
          fullWidthSearch: decodeBoolean(row.fullWidthSearch),
          rowCount: decodeNumber(row.rowCount),
          vertical: decodeBoolean(row.vertical),
          minRowH: decodeNumber(row.minRowH),
          stacked: decodeBoolean(row.stacked),
          hasFooter: decodeBoolean(row.hasFooter),
          selectionUpdated: decodeBoolean(row.selectionUpdated),
          initialDetailText: decodeString(row.initialDetailText),
          listText: decodeString(row.listText),
          detailButtons: decodeArray(decodeString)(row.detailButtons),
          noteText: decodeString(row.noteText),
          overflow: decodeBoolean(row.overflow),
        }
      })
      expect(geom.fullWidthSearch).toBe(true)
      expect(geom.rowCount).toBeGreaterThanOrEqual(2)
      expect(geom.vertical).toBe(true)
      expect(geom.minRowH).toBeGreaterThanOrEqual(56)
      expect(geom.stacked).toBe(true)
      expect(geom.hasFooter).toBe(false)
      expect(geom.selectionUpdated).toBe(true)
      expect(geom.overflow).toBe(false)

      if (id === 105) {
        expect(geom.initialDetailText).toContain("Project")
        expect(geom.initialDetailText).toContain("Auto-invoke")
        expect(geom.noteText).toContain("installed skills")
        expect(geom.noteText).toContain("connected machine")
        await until(page, `!!document.querySelector('[data-management-page="105"] section[aria-label="Selected skill details"] [aria-label="Active in this Session"]')`, "activate skill switch")
        await page.evaluate(`document.querySelector('[data-management-page="105"] section[aria-label="Selected skill details"] [aria-label="Active in this Session"]').click()`)
        await until(page, `(el => el?.checked === true || el?.getAttribute('aria-checked') === 'true')(document.querySelector('[data-management-page="105"] section[aria-label="Selected skill details"] [aria-label="Active in this Session"]'))`, "skill activated in session")
        const activated = await page.evaluate(`(window.requestLog ?? []).some((entry) => entry.operation === 'session.skill' && entry.input?.skill === 'frontend-workflow')`, decodeBoolean)
        expect(activated).toBe(true)
      } else {
        expect(geom.listText).toContain("core-fs")
        expect(geom.listText).toContain("team-lint")
        expect(geom.listText).not.toContain("plan")
        expect(geom.listText).not.toContain("review")
        expect(geom.initialDetailText).toContain("Built-in")
        expect(geom.initialDetailText).toContain("Read-only (managed on connected machine)")
        expect(geom.initialDetailText).toContain("read_file")
        expect(geom.detailButtons).toEqual([])
        expect(geom.noteText).toContain("installed plugins")
        expect(geom.noteText).toContain("connected machine")
      }

      await page.setViewport(375, 812)
      expect(await page.evaluate(`document.documentElement.scrollWidth > document.documentElement.clientWidth`, decodeBoolean)).toBe(false)
    }

    const mutations = await page.evaluate(`(window.requestLog ?? []).map(entry => entry.operation).filter(op =>
      ['provider.auth.key', 'provider.auth.begin', 'provider.auth.cancel', 'provider.auth.complete', 'provider.auth.refresh', 'dots.set', 'dots.attach', 'dots.detach'].includes(op)
    )`, decodeArray(decodeString))
    expect(mutations).toEqual([])
  } finally {
    await page.close()
  }
}, 45_000)

test("management overview navigates, rail search finds management pages, and light/narrow layouts stay clean", async () => {
  const page = await browser.openPage()
  try {
    await page.setColorScheme("light")
    await page.setViewport(1363, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/overview`)
    await until(page, `document.querySelector('[data-management-page="101"]') !== null`, "overview light")

    await page.evaluate(`[...document.querySelectorAll('[data-management-page="101"] [aria-label="Management tools"] button')].find(btn => btn.textContent?.includes('Browser targets'))?.click()`)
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
    for (const [id, guidance] of [[104, "Add server"], [105, "installed skills"], [106, "installed plugins"]] as const) {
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

test("provider search and filter survive account drilldown, and a direct screen jump drops the old Back target", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/providers`)
    await until(page, `!!document.querySelector('[data-management-page="102"] .mg-search')`, "provider search")
    await page.evaluate(`(() => {
      const input = document.querySelector('.mg-search')
      input.value = 'test query'
      input.dispatchEvent(new Event('input', { bubbles: true }))
      document.querySelector('.mg-filters button:last-child').click()
      const accounts = [...document.querySelectorAll('.preferences__link')].find(b => b.textContent.includes('Provider accounts'))
      accounts.focus()
      accounts.click()
    })()`)
    await until(page, `!!document.querySelector('[data-management-page="103"]')`, "accounts")
    await page.evaluate(`document.querySelector('.preferences__origin').click()`)
    await until(page, `!!document.querySelector('.mg-search')`, "registry restored")
    expect(await page.evaluate(`document.querySelector('.mg-search').value`, decodeString)).toBe("test query")
    expect(await page.evaluate(`document.querySelector('.mg-filters [aria-pressed=true]').textContent`, decodeString)).toBe("Available")
    expect(await page.evaluate(`document.activeElement.textContent.trim()`, decodeString)).toBe("Provider accounts")
    await page.evaluate(`document.activeElement.click()`)
    await until(page, `!!document.querySelector('[data-management-page="103"]')`, "second drilldown")
    await page.evaluate(`location.hash = '#screen/110'`)
    await until(page, `!!document.querySelector('[data-management-page="110"]')`, "direct diagnostics jump")
    expect(await page.evaluate(`document.querySelector('.preferences__origin') === null`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("management switches from the suite detail track to All pages without changing Settings geometry", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1363, 936)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/overview`)
    await until(page, `!!document.querySelector('[data-management-page="101"]')`, "overview")
    const width = () => page.evaluate(`document.querySelector('.preferences__inner').offsetWidth`, decodeNumber)
    expect(await width()).toBe(924)
    expect(await page.evaluate(`document.querySelector('.preferences__heading').textContent.includes('Management')`, decodeBoolean)).toBe(true)
    await page.setViewport(375, 812)
    expect(await width()).toBe(339)
    expect(await page.evaluate(`document.querySelector('.preferences__back').textContent.trim()`, decodeString)).toBe("All pages")
    await page.evaluate(`document.querySelector('.preferences__back').click()`)
    await until(page, `document.activeElement?.getAttribute('aria-current') === 'page'`, "selected page focused")
    await page.evaluate(`document.querySelector('.preferences__rail nav button').click()`)
    await until(page, `!!document.querySelector('.preferences__themes')`, "Appearance")
    expect(await width()).toBe(333)
    expect(await page.evaluate(`document.querySelector('.preferences__back').textContent.trim()`, decodeString)).toBe("All settings")
  } finally { await page.close() }
}, 30_000)

test("Settings page changes animate once per destination and respect reduced motion", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/overview`)
    await until(page, `!!document.querySelector('[data-management-page="101"]')`, "overview")
    const duration = () => page.evaluate(`getComputedStyle(document.querySelector('.preferences__inner')).animationDuration`, decodeString)
    expect(await duration()).toBe("0.26s")
    await page.evaluate(`Promise.all(document.querySelector('.preferences__inner').getAnimations().map(a => a.finished)).then(() => true)`)
    await page.evaluate(`window.entries = 0; document.addEventListener('animationstart', e => { if (e.target.matches('.preferences__inner')) window.entries++ }); location.hash = '#settings/updates'`)
    await until(page, `window.entries === 1`, "one destination animation")
    await page.setReducedMotion(true)
    await page.evaluate(`location.hash = '#settings/appearance'`)
    await until(page, `!!document.querySelector('.preferences__themes')`, "Appearance")
    expect(await duration()).toBe("0s")
    expect(await page.evaluate(`window.entries`, decodeNumber)).toBe(1)
  } finally { await page.close() }
}, 30_000)

test("Enter on an exact management title takes precedence over partial Settings matches", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/appearance`)
    await until(page, `!!document.querySelector('.preferences__rail input')`, "search")
    const open = (query: string) => page.evaluate(`(() => {
      const input = document.querySelector('.preferences__rail input')
      input.value = ${JSON.stringify(query)}
      input.dispatchEvent(new Event('input', { bubbles: true }))
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      return document.querySelector('.preferences__heading h1').textContent
    })()`, decodeString)
    expect(await open("skills")).toBe("Skills")
    expect(await open("agents")).toBe("Agents & skills")
    expect(await open("  UPDATES  ")).toBe("Updates")
    expect(await open("machine")).toBe("Machine & pairing")
  } finally { await page.close() }
}, 30_000)

test("the MCP form adds an HTTPS server, disconnects and reconnects it, and sends nothing for a command", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#screen/104`)
    await until(page, `!!document.querySelector('form[aria-label="Add MCP server"] button[type="submit"]:not([disabled])')`, "MCP add form")
    const add = (name: string, address: string) => page.evaluate(`(() => {
      const fields = document.querySelectorAll('form[aria-label="Add MCP server"] input')
      for (const [field, value] of [[fields[0], ${JSON.stringify(name)}], [fields[1], ${JSON.stringify(address)}]]) { field.value = value; field.dispatchEvent(new Event('input', { bubbles: true })) }
      document.querySelector('form[aria-label="Add MCP server"] button[type="submit"]').click()
    })()`)
    const adds = () => page.evaluate(`window.requestLog.filter(item => item.operation === 'mcp.add').length`, decodeNumber)
    const shows = (text: string) => until(page, `document.querySelector('.mcp-servers').textContent.includes(${JSON.stringify(text)})`, text)
    for (const [address, reason] of [["npx -y made-up-server", "must be added on the machine itself. Nothing was sent."], ["nonsense", "Enter a complete HTTPS address."], ["https://user:pw@example.test/mcp", "Remove the user name and password"]] as const) {
      await add("docs", address)
      await shows(reason)
      expect(await adds()).toBe(0)
    }
    await add("docs", "https://example.test/mcp")
    await until(page, `!!document.querySelector('[aria-label="Disconnect docs"]:not([disabled])')`, "added and connected")
    await page.evaluate(`document.querySelector('[aria-label="Disconnect docs"]').click()`)
    await until(page, `!!document.querySelector('[aria-label="Connect docs"]:not([disabled])')`, "disconnected")
    await page.evaluate(`document.querySelector('[aria-label="Connect docs"]').click()`)
    await until(page, `!!document.querySelector('[aria-label="Disconnect docs"]')`, "connected again")
    await add("away", "https://unreachable.example.test/mcp")
    await shows("Could not reach the server")
    expect(await adds()).toBe(2)
  } finally {
    await page.close()
  }
}, 60000)

test("#99 Escape returns keyboard focus to the original shelf button, not another visible file", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1#screen/99`)
    const shelf = `#session-companion-panel:not([inert]) [data-artifact-dock]`
    const open = `[...document.querySelectorAll('.suite-page .artifact-viewer button')].find(button => button.textContent === 'Open artifact shelf')`
    await until(page, `!!${open}`, "Open artifact shelf")
    await page.evaluate(`${open}.click()`)
    await until(page, `!!document.querySelector('${shelf} input[type="file"]')`, "local file picker")
    await page.evaluate(`(() => {
      const picker = document.querySelector('${shelf} input[type="file"]')
      const files = new DataTransfer()
      for (const name of ['report.txt', 'notes.md']) files.items.add(new File(['Release notes'], name, { type: 'text/plain' }))
      picker.files = files.files
      picker.dispatchEvent(new Event('change', { bubbles: true }))
    })()`)
    await until(page, `!!document.querySelector('.artifact-dock__viewer[aria-label="Preview report.txt"]')`, "initial preview")
    await page.pressEscape()
    await until(page, `!document.querySelector('.artifact-dock__viewer')`, "initial preview closed")
    await page.evaluate(`window.originalOpener = document.querySelector('${shelf} button[data-local-artifact-id][title="notes.md"]'); window.originalOpener.focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `document.activeElement?.closest('.artifact-dock__viewer')?.getAttribute('aria-label') === 'Preview notes.md'`, "focus entered second preview")
    await page.pressEscape()
    await until(page, `!document.querySelector('.artifact-dock__viewer')`, "second preview closed")
    expect(await page.evaluate(`window.originalOpener.isConnected && window.originalOpener.checkVisibility() && document.activeElement === window.originalOpener`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("Artifact viewer opens the Session shelf on Board and the MCP app page explains a missing completed result", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1#screen/99`)
    await until(page, `!!document.querySelector('.suite-page .artifact-viewer')?.getClientRects().length`, "artifact viewer page")
    await page.evaluate(`[...document.querySelectorAll('.artifact-viewer button')].find(button => button.textContent === 'Open artifact shelf').click()`)
    await until(page, `!!document.querySelector('#session-companion-panel:not([inert]) [data-artifact-dock]')?.getClientRects().length`, "Session artifact shelf")
    expect(await page.evaluate(`document.querySelector('.conversation-pane').dataset.sessionView`, decodeString)).toBe("board")
    await page.evaluate(`location.hash = '#screen/100'`)
    await until(page, `!!document.querySelector('.suite-page[aria-label="Files & results"] [data-mcp-picker] [role=status]')?.getClientRects().length`, "MCP prerequisite")
    expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`, decodeNumber)).toBe(0)
    expect(await page.evaluate(`document.querySelector('[data-mcp-picker]').textContent`, decodeString)).toContain("completed tool result")
    expect(await page.evaluate(`window.requestLog.filter(item => item.operation.startsWith('mcp.app.')).length`, decodeNumber)).toBe(0)
    await page.evaluate(`location.hash = '#screen/101'`)
    await until(page, `!!document.querySelector('[data-management-page="101"]') && !document.querySelector('[data-mcp-picker]')`, "management without stale picker")
  } finally { await page.close() }
}, 30_000)

test("MCP app checks only the chosen completed result, retains its text and closes on navigation", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&mcpApp=1#screen/100`)
    await until(page, `!!document.querySelector('.suite-page[aria-label="Files & results"] [data-mcp-picker] [data-mcp-result="call_report"]')?.getClientRects().length`, "completed result picker")
    expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`, decodeNumber)).toBe(0)
    await page.evaluate(`document.querySelector('[data-mcp-result="call_report"]').click()`)
    await until(page, `!!document.querySelector('[data-mcp-picker] .mcp-app-result')`, "chosen result")
    expect(await page.evaluate(`window.requestLog.filter(item => item.operation.startsWith('mcp.app.')).length`, decodeNumber)).toBe(0)
    expect(await page.evaluate(`document.querySelector('[data-mcp-picker]').textContent`, decodeString)).toContain("Canonical report result")
    await page.evaluate(`document.querySelector('[data-mcp-picker] .mcp-app-result button').click()`)
    await until(page, `!!document.querySelector('[data-mcp-picker] iframe[sandbox="allow-scripts"]:not([hidden])')`, "scoped MCP app")
    expect(await page.evaluate(`window.requestLog.filter(item => item.operation === 'mcp.app.view').map(item => item.input)`)).toEqual([{ messageID: "msg_mcp_app", callID: "call_report" }])
    await page.evaluate(`location.hash = '#screen/99'`)
    await until(page, `!document.querySelector('[data-mcp-picker]') && !!document.querySelector('.suite-page .artifact-viewer')`, "artifact shelf after MCP")
  } finally { await page.close() }
}, 30_000)

test("wide signed-out page search clears first, restores detail focus second, and retains the access-key draft", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(950, 816)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?account=signedout#screen/65`)
    await until(page, `!!document.querySelector('#remote-access-key')`, "sign in")
    await page.evaluate(`(() => {
      const draft = document.querySelector('#remote-access-key')
      draft.value = 'partial'
      draft.dispatchEvent(new Event('input', {bubbles:true}))
      document.querySelector('#remote-access-key').blur()
    })()`)
    await page.pressKey("/", "Slash", 191, "/")
    await until(page, `document.activeElement?.getAttribute('aria-label') === 'Find a page'`, "wide signed-out search")
    await page.evaluate(`(() => {
      const search = document.querySelector('.sign-in__layout input[type=search]')
      search.value = 'pair'
      search.dispatchEvent(new Event('input', {bubbles:true}))
    })()`)
    await page.pressEscape()
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`, decodeString)).toBe("Find a page")
    await page.pressEscape()
    expect(await page.evaluate(`document.activeElement.textContent`, decodeString)).toBe("Sign in")
    expect(await page.evaluate(`document.querySelector('#remote-access-key').value`, decodeString)).toBe("partial")
  } finally { await page.close() }
}, 30_000)

test("signed-out page search clears first, restores detail focus second, and retains the access-key draft", async () => {
  const page = await browser.openPage()
  try {
    await page.setMobileViewport(375, 812)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?account=signedout#screen/65`)
    const access = "main.phone.pd-access"
    const manual = named("Device code", access)
    const key = `${access} input[type=password]`
    const dialog = 'dialog[aria-label="All pages"][open]'
    const search = element(`${dialog} input[type=search][aria-label="Find a page"]`)
    await until(page, `${screen} === 'signin' && !!${manual}`, "sign in")
    const route = await page.evaluate(`location.pathname + location.search`)
    expect(await page.evaluate(`[!!${named("Browser", access)}, !!${named("Workspace invitation", access)}, !!document.querySelector('.app, main.sign-in, .phone__tabs'), document.querySelector('#checkBar strong')?.textContent]`)).toEqual([true, true, false, "Sign in"])
    await tap(page, element(`${access} details > summary`))
    expect(await page.evaluate(`document.querySelector('${access} details[open]').innerText`)).toContain("The connected machine runs tools")
    await tap(page, element(`${access} details > summary`))
    expect(await page.evaluate(`(() => {
      const mark = document.querySelector('${access} .phone-mark').getBoundingClientRect()
      const theme = document.querySelector('${access} [aria-label^="Theme:"]').getBoundingClientRect()
      return [mark.left, innerWidth - theme.right, theme.width, theme.height, mark.top + mark.height / 2 === theme.top + theme.height / 2,
        document.querySelector('#checkBar [data-action="check"]').disabled, document.querySelector('#checkBar').getBoundingClientRect().height]
    })()`)).toEqual([20, 20, 44, 44, true, true, 46])
    const index = element('#checkBar [data-action="screens"]')
    await tap(page, index)
    await until(page, `!!document.querySelector('#directory:modal') && document.activeElement?.id === 'idxQ'`, "signed-out screen directory")
    expect(await page.evaluate(`[document.querySelectorAll('#directory .jump-to').length, document.querySelectorAll('#directory .screen-check:disabled').length, !!${named("Guided tour", "#directory")}]`)).toEqual([135, 135, true])
    await page.pressEscape()
    await until(page, `!document.querySelector('#directory') && document.activeElement === ${index}`, "return to the screen review bar")
    await tap(page, manual)
    await until(page, `${screen} === 'code' && !!${element(key)}`, "manual sign-in")
    expect(await page.evaluate(`${named("Review sign-in", access)}.disabled`)).toBe(true)
    await input(page, key, "partial")
    await tap(page, named("All pages", access))
    await until(page, `document.activeElement === ${search}`, "signed-out page search")
    await idle(page)
    const searchBox = () => page.evaluate(`(() => {
      const box = ${search}.closest('label').getBoundingClientRect()
      return [box.x, box.y, box.width, box.height]
    })()`)
    const initialBox = await searchBox()
    await typeText(page, "pair")
    expect(await searchBox()).toEqual(initialBox)
    expect(await page.evaluate(`Array.from(document.querySelectorAll('${dialog} nav button'), b => b.innerText.trim())`)).toEqual(["Machine & pairing", "Pair a device"])
    await page.pressKey("Tab", "Tab", 9, undefined, 8)
    expect(await page.evaluate(`document.activeElement === ${named("Close All pages", dialog)}`)).toBe(true)
    const closeHint = element(`${dialog} [role="tooltip"]`)
    expect(await page.evaluate(`${closeHint}?.textContent`)).toBe("Close All pages")
    await page.pressEscape()
    expect(await page.evaluate(`!${closeHint} && ${element(dialog)}?.matches(':modal') && document.activeElement === ${named("Close All pages", dialog)}`)).toBe(true)
    expect(await page.evaluate(`${search}.value`)).toBe("pair")
    await page.pressEscape()
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`, decodeString)).toBe("Find a page")
    expect(await page.evaluate(`${search}.value`)).toBe("")
    expect(await page.evaluate(`document.querySelectorAll('${dialog} nav button').length`)).toBe(135)
    await page.pressEscape()
    await until(page, `!document.querySelector('dialog[aria-label="All pages"]') && document.activeElement === document.querySelector('${access} h1')`, "manual sign-in focus restored")
    expect(await page.evaluate(`document.activeElement.textContent`, decodeString)).toBe("Manual sign-in")
    expect(await page.evaluate(`${element(key)}.value`, decodeString)).toBe("partial")
    expect(await page.evaluate(`location.hash`)).toBe("#screen/65")
    await page.pressKey("/", "Slash", 191, "/")
    await until(page, `document.activeElement === ${search}`, "keyboard page search")
    await typeText(page, "no such page")
    expect(await page.evaluate(`document.querySelector('${dialog} [role=status]').innerText`)).toBe("No matching pages.")
    await page.pressKey("Enter", "Enter", 13, "\r")
    expect(await page.evaluate(`document.activeElement === ${search} && location.hash === '#screen/65'`)).toBe(true)
    await page.pressEscape()
    await typeText(page, "pair a device")
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `!document.querySelector('dialog[aria-label="All pages"]') && location.hash === '#screen/67' && document.querySelector('${access} [role=status]')?.textContent === 'Sign in to open Pair a device.'`, "pairing requires sign-in")
    expect(await page.evaluate(`location.pathname + location.search`)).toBe(route)
    expect(await page.evaluate(`${element(key)}.value`)).toBe("partial")
    await tap(page, named("Review sign-in", access))
    expect(await page.evaluate(`document.querySelector('${access} [role=alert]').innerText`)).toContain("32-character access key")
    expect(await page.evaluate(`[${element(key)}.getAttribute('aria-invalid'), document.documentElement.scrollWidth > innerWidth, (location.href + JSON.stringify(history.state) + JSON.stringify(localStorage) + JSON.stringify(sessionStorage)).includes('partial'), window.remoteEnrollmentReport(), window.remoteMutationReport()]`)).toEqual(["true", false, false, [], []])
    expect(await page.evaluate(`performance.getEntriesByType('resource').map(entry => new URL(entry.name).pathname).filter(path => path.startsWith('/api/auth/'))`)).toEqual([])
    await tap(page, named("Back to sign in", access))
    await until(page, `${screen} === 'signin' && !!${manual}`, "sign-in methods restored")
    await tap(page, manual)
    expect(await page.evaluate(`${element(key)}.value`)).toBe("")
    await input(page, key, "ABCD".repeat(8))
    await tap(page, named("Review sign-in", access))
    expect(await page.evaluate(`[!!${named("Sign in", access)}?.matches(':enabled'), !!${element(key)}, document.body.innerText.includes('ABCD'.repeat(8))]`)).toEqual([true, false, false])
    await tap(page, named("Cancel", access))
    expect(await page.evaluate(`[${element(key)}.value, ${named("Review sign-in", access)}.disabled, performance.getEntriesByType('resource').some(entry => new URL(entry.name).pathname.startsWith('/api/auth/'))]`)).toEqual(["", true, false])
    await page.pressEscape()
    await until(page, `${screen} === 'signin' && document.activeElement === document.querySelector('${access} h1')`, "sign-in heading after Escape")
    await tap(page, named("Exit review", "#checkBar"))
    await until(page, `!location.hash && !document.querySelector('#checkBar') && !!${manual}`, "end signed-out review locally")
    expect(await page.evaluate(`location.pathname + location.search`)).toBe(route)
  } finally { await page.close() }
}, 30_000)

test("Team detail opens the coordination group named by the selected Project row", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=connected-evidence-1440&sessionView=board&parity=project`)
    await until(page, `!!document.querySelector('.conversation-pane') && window.requestLog.some(r => r.operation === 'coordination.get')`, "selected Team")
    await page.evaluate(`location.hash = 'screen/11'`)
    const project = `[...document.querySelectorAll('[data-detail="agent"] .team-ops__inline-link')].find(button => button.textContent.trim() === 'Release train')`
    await until(page, `!!${project}`, "selected Project row")
    await page.evaluate(`${project}.click()`)
    await until(page, `location.pathname === '/remote/projects'`, "project route")
    expect(await page.evaluate(`new URL(location.href).searchParams.get('group_id')`, decodeString)).toBe("cgrp_release")
  } finally { await page.close() }
}, 30_000)

test("voice conversation shows the active runtime provider and checks that route only once before audio", async () => {
  const page = await browser.openPage()
  try {
    await page.injectOnNewDocument(`Object.defineProperty(navigator.mediaDevices, 'getUserMedia', { value: async () => { throw new DOMException('No fixture microphone', 'NotFoundError') } })`)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-1440&voiceFixture&voiceProvider=openai`)
    await until(page, `!!document.querySelector('.composer__input:not(:disabled)') && window.remoteCapabilityReads() > 0`, "voice availability")
    await page.evaluate(`location.hash = 'screen/112'`)
    await until(page, `!!document.querySelector('.voice-conversation__primary')`, "voice conversation")
    expect(await page.evaluate(`document.querySelector('.voice-conversation__route').textContent`, decodeString)).toContain("OpenAI Realtime")
    await page.evaluate(`(() => { const start = document.querySelector('.voice-conversation__primary'); start.click(); start.click() })()`)
    await until(page, `document.querySelector('.voice-conversation')?.dataset.state === 'error'`, "microphone unavailable")
    expect(await page.evaluate(`voiceFixture.report().checks.map(r => r.provider)`)).toEqual(["openaiRealtime"])
    expect(await page.evaluate(`voiceFixture.report().starts.length`, decodeNumber)).toBe(0)
  } finally { await page.close() }
}, 30_000)
