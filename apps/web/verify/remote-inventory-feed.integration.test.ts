import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString } from "./cdp"
import { chooseWorkspace } from "./workspace-controls"
import { sessionPage } from "../test/session-pages"
import { startRelayDouble } from "../test/relay-double"

const port = 4377
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore",
  })
  for (let attempt = 0; attempt < 300; attempt += 1) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(browserPath, 980, 760)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Inventory fixture server did not start")
}, 90_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 90_000)

type InventoryPage = Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>

async function openInventory(page: InventoryPage, url: string) {
  await page.navigate(url)
  await page.evaluate(`new Promise((resolve, reject) => {
    const until = performance.now() + 15000
    const check = () => {
      if (window.remoteInventoryReport && document.querySelector('.workspace__scroll')) resolve(true)
      else if (performance.now() >= until) reject(new Error('Inventory fixture did not mount'))
      else requestAnimationFrame(check)
    }
    check()
  })`)
}

async function orderedRelay() {
  const sessions = Array.from({ length: 100 }, (_, index) => ({ id: `ses_ordered_${index}`, title: `Ordered Session ${index}`, projectID: "prj_ordered",
    location: { directory: "/workspace/ordered" }, cost: 0, tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
    time: { created: 1, updated: 1_000 - index, active: 1_000 - index } }))
  const state = { waiting: new Set([sessions[0]!.id]), rejectAnchor: false }
  const relay = await startRelayDouble({ handler: (request) => {
    if (request.operation === "workspace.list") return { ok: true, value: { data: [{ id: "wsp_ordered", name: "Ordered", projectID: "prj_ordered", directory: "/workspace/ordered" }] } }
    if (request.operation === "session.status") return { ok: true, value: { running: [], attention: [...state.waiting] } }
    if (request.operation !== "session.list") return "default"
    if (state.rejectAnchor && request.input?.around !== undefined) return { ok: false, code: "invalid_message", message: 'Unknown input field "around"' }
    return { ok: true, value: sessionPage(sessions, request.input, new Set(), state.waiting) }
  } })
  return { sessions, state, relay }
}

describe("remote inventory feed", () => {
  test("restores an unfocused interior anchor moved outside overscan behind an existing Waiting leader", async () => {
    for (const width of [390, 1440]) {
      const fixture = await orderedRelay()
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, 900)
        await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&relaySessions=1&relay=${encodeURIComponent(fixture.relay.wsURL("dev_studio"))}`)
        for (let attempt = 0; attempt < 1200 && !await page.evaluate(`window.providerAuthState?.().sessions.length === 25 && window.providerAuthState().carouselStatus === 'ready'`); attempt++) await Bun.sleep(25)
        for (const count of [50, 75]) {
          await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.scrollTop = root.scrollHeight; root.dispatchEvent(new WheelEvent('wheel', { deltaY: 250, bubbles: true })); })()`)
          for (let attempt = 0; attempt < 1200 && !await page.evaluate(`window.providerAuthState().sessions.length === ${count} && !window.providerAuthState().sessionPageLoading`); attempt++) await Bun.sleep(25)
        }
        await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); const body = document.querySelector('.sessions-table__body'); const rows = [...body.querySelectorAll('.sessions-table__row')]; const step = (rows[1].getBoundingClientRect().top - rows[0].getBoundingClientRect().top) / (Number(rows[1].dataset.index) - Number(rows[0].dataset.index)); root.tabIndex = 0; root.focus(); root.scrollTop += body.getBoundingClientRect().top - root.getBoundingClientRect().top + 40 * step + 4; root.dispatchEvent(new Event('scroll')); })()`)
        for (let attempt = 0; attempt < 20; attempt++) {
          if (await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => { const root = document.querySelector('.workspace__scroll'); const row = document.querySelector('.sessions-table__row[data-index="40"]'); const delta = row.getBoundingClientRect().top - root.getBoundingClientRect().top + 4; if (Math.abs(delta) <= 1) return resolve(true); root.scrollTop += delta; root.dispatchEvent(new Event('scroll')); resolve(false) })))`)) break
        }
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        const before = await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll').getBoundingClientRect(); const row = [...document.querySelectorAll('.sessions-table__row')].find(row => row.getBoundingClientRect().bottom > root.top && row.getBoundingClientRect().top < root.bottom); window.anchorID = row.dataset.sessionId; const sessions = window.providerAuthState().sessions; return { id: window.anchorID, offset: row.getBoundingClientRect().top - root.top, first: sessions[0].id, last: sessions.at(-1).id, index: sessions.findIndex(item => item.id === window.anchorID), focused: Boolean(document.activeElement?.closest('.sessions-table__row')) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, id: (decodeString)(record["id"]), offset: (decodeNumber)(record["offset"]), first: (decodeString)(record["first"]), last: (decodeString)(record["last"]), index: (decodeNumber)(record["index"]), focused: (decodeBoolean)(record["focused"]) } })
        expect(before.index).toBe(40)
        expect(before.focused).toBe(false)
        fixture.state.waiting.add(before.id)
        fixture.relay.pushStatus([], [...fixture.state.waiting])
        for (let attempt = 0; attempt < 1200 && !await page.evaluate(`window.providerAuthState().sessions[1]?.id === window.anchorID && !window.providerAuthState().sessionPageLoading`); attempt++) await Bun.sleep(25)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        const after = await page.evaluate(`(() => { const sessions = window.providerAuthState().sessions; const root = document.querySelector('.workspace__scroll'); const row = [...document.querySelectorAll('.sessions-table__row')].find(row => row.dataset.sessionId === window.anchorID); return { rows: sessions.length, first: sessions[0].id, last: sessions.at(-1).id, index: sessions.findIndex(item => item.id === window.anchorID), focused: document.activeElement === root, mounted: document.querySelectorAll('.sessions-table__row').length, offset: row ? row.getBoundingClientRect().top - root.getBoundingClientRect().top : null } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, rows: (decodeNumber)(record["rows"]), first: (decodeString)(record["first"]), last: (decodeString)(record["last"]), index: (decodeNumber)(record["index"]), focused: (decodeBoolean)(record["focused"]), mounted: (decodeNumber)(record["mounted"]), offset: (decodeNullable(decodeNumber))(record["offset"]) } })
        expect(after).toMatchObject({ rows: 75, first: before.first, last: before.last, index: 1, focused: true })
        expect(after.mounted).toBeLessThan(40)
        expect(after.offset).not.toBeNull()
        expect(Math.abs(after.offset! - before.offset)).toBeLessThanOrEqual(2)
      } finally { await page.close(); await fixture.relay.stop() }
    }
  }, 90_000)

  test("an unsupported anchored refresh reports an update in the list region without disabling the existing list", async () => {
    const fixture = await orderedRelay()
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&relaySessions=1&relay=${encodeURIComponent(fixture.relay.wsURL("dev_studio"))}`)
      for (let attempt = 0; attempt < 1200 && !await page.evaluate(`window.providerAuthState?.().sessions.length === 25 && window.providerAuthState().carouselStatus === 'ready'`); attempt++) await Bun.sleep(25)
      await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.scrollTop = 700; root.dispatchEvent(new Event('scroll')); })()`)
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
      fixture.state.rejectAnchor = true
      fixture.relay.pushSessions(fixture.sessions.map((session) => session.id))
      for (let attempt = 0; attempt < 1200 && !fixture.relay.requests.some((request) => request.input?.around !== undefined); attempt++) await Bun.sleep(25)
      for (let attempt = 0; attempt < 1200 && await page.evaluate(`window.providerAuthState().sessionPageLoading`, decodeBoolean); attempt++) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('.sessions-page [role=status][aria-label="Session list status"]')?.textContent ?? ''`)).toContain("Update YCoding on this machine")
      expect(await page.evaluate(`({ connection: window.providerAuthState().connection.kind, status: window.providerAuthState().sessionListStatus, rows: window.providerAuthState().sessions.length, next: window.providerAuthState().sessionHasNext, enabled: [...document.querySelectorAll('.sessions-table__select')].every(item => !item.disabled) })`)).toEqual({ connection: "connected", status: "ready", rows: 25, next: true, enabled: true })
    } finally { await page.close(); await fixture.relay.stop() }
  })

  test("status rebasing keeps the scrolled Session anchor and the retained three-page window", async () => {
    for (const width of [390, 1440]) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, 900)
        await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&inventoryCount=240&sessionListDelay=100`)
        for (let attempt = 0; attempt < 1200 && !await page.evaluate(`window.remoteInventoryReport?.().rows === 25 && window.providerAuthState?.().carouselSessions?.length === 10`); attempt++) await Bun.sleep(25)
        await page.evaluate(`const root = document.querySelector('.workspace__scroll'); root.tabIndex = 0; root.focus()`)
        for (let index = 0; index < 3; index++) {
          const requests = await page.evaluate(`window.remoteInventoryReport().workspaceRequests`, decodeNumber)
          await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.scrollTop = root.scrollHeight; root.dispatchEvent(new WheelEvent('wheel', { deltaY: 250, bubbles: true })); })()`)
          for (let attempt = 0; attempt < 1200 && !await page.evaluate(`window.remoteInventoryReport().workspaceRequests > ${requests} && !window.providerAuthState().sessionPageLoading`); attempt++) await Bun.sleep(25)
        }
        expect(await page.evaluate(`window.remoteInventoryReport().rows`)).toBe(75)
        await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.scrollTop = Math.max(0, root.scrollHeight - root.clientHeight - 300); root.dispatchEvent(new Event('scroll')); })()`)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        const before = await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll').getBoundingClientRect(); const row = [...document.querySelectorAll('.sessions-table__row')].find(row => row.getBoundingClientRect().bottom > root.top && row.getBoundingClientRect().top < root.bottom); window.anchorID = row.dataset.sessionId; return { id: window.anchorID, offset: row.getBoundingClientRect().top - root.top, requests: window.remoteInventoryReport().workspaceRequests } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, id: (decodeString)(record["id"]), offset: (decodeNumber)(record["offset"]), requests: (decodeNumber)(record["requests"]) } })
        await page.evaluate(`window.remoteStatus(['ses_inventory_14000'], [window.anchorID])`)
        for (let attempt = 0; attempt < 1200 && !await page.evaluate(`window.remoteInventoryReport().workspaceRequests > ${before.requests} && !window.providerAuthState().sessionPageLoading`); attempt++) await Bun.sleep(25)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        const after = await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll').getBoundingClientRect(); const row = [...document.querySelectorAll('.sessions-table__row')].find(row => row.dataset.sessionId === window.anchorID); return { rows: window.remoteInventoryReport().rows, offset: row ? row.getBoundingClientRect().top - root.top : null, anchored: window.remoteInventoryReport().inputs.some(input => input.around === window.anchorID) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, rows: (decodeNumber)(record["rows"]), offset: (decodeNullable(decodeNumber))(record["offset"]), anchored: (decodeBoolean)(record["anchored"]) } })
        expect(after.rows).toBe(75)
        expect(after.anchored).toBe(true)
        expect(after.offset).not.toBeNull()
        expect(Math.abs(after.offset! - before.offset)).toBeLessThanOrEqual(2)
      } finally { await page.close() }
    }
  }, 90_000)

  test("keeps Sessions sheet rows enabled on a background read and disables them only for a changed filter", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) for (const reduced of [false, true]) {
        const scope = '.overlay--sessions-sheet[open]'
        await page.setViewport(width!, height!)
        await page.setColorScheme(theme)
        await page.setReducedMotion(reduced)
        await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=chat&inventoryCount=240&sessionListDelay=900`)
        await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
        for (let attempt = 0; attempt < 600 && !await page.evaluate(`window.remoteInventoryReport().listStatus === 'ready' && Number(document.querySelector('${scope} .session-list [aria-setsize]')?.getAttribute('aria-setsize') ?? 0) === window.remoteInventoryReport().rows`); attempt++) await Bun.sleep(50)
        const baseline = await page.evaluate(`(() => { const list = document.querySelector('${scope} .session-list'); return { requests: window.remoteInventoryReport().workspaceRequests, rows: Number(list.querySelector('[aria-setsize]')?.getAttribute('aria-setsize') ?? 0), busy: list.getAttribute('aria-busy') === 'true', enabled: [...list.querySelectorAll('.session-row')].every(row => !row.disabled) }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, requests: (decodeNumber)(record["requests"]), rows: (decodeNumber)(record["rows"]), busy: (decodeBoolean)(record["busy"]), enabled: (decodeBoolean)(record["enabled"]) } })
        expect(baseline, `${width}x${height} ${theme} reduced=${reduced}`).toMatchObject({ requests: 1, rows: 26, busy: false, enabled: true })
        expect(await page.evaluate(`({ limit: window.remoteInventoryReport().inputs.find(input => input.workspace !== undefined).limit, paginated: window.providerAuthState().sessions.filter(session => session.id.startsWith('ses_inventory_')).length, first: window.remoteInventoryReport().first })`)).toEqual({ limit: 25, paginated: 25, first: "ses_fixture" })
        await page.evaluate(`window.remoteInvalidateSessions()`)
        for (let attempt = 0; attempt < 1500 && await page.evaluate(`window.remoteInventoryReport().workspaceRequests`, decodeNumber) <= baseline.requests; attempt++) await Bun.sleep(20)
        expect(await page.evaluate(`(() => { const list = document.querySelector('${scope} .session-list'); return { status: window.remoteInventoryReport().listStatus, busy: list.getAttribute('aria-busy') === 'true', enabled: [...list.querySelectorAll('.session-row')].every(row => !row.disabled), rows: Number(list.querySelector('[aria-setsize]')?.getAttribute('aria-setsize') ?? 0) }; })()`))
          .toEqual({ status: "ready", busy: false, enabled: true, rows: 26 })
        for (let attempt = 0; attempt < 1500 && await page.evaluate(`window.remoteInventoryReport().listStatus`) !== "ready"; attempt++) await Bun.sleep(20)
        const residentRows = await page.evaluate(`Number(document.querySelector('${scope} .session-list [aria-setsize]')?.getAttribute('aria-setsize') ?? 0)`, decodeNumber)
        expect(residentRows).toBeGreaterThanOrEqual(baseline.rows)
        await page.evaluate(`(() => { const input = document.querySelector('${scope} input[type=search]'); input.value = 'Inventory Session 0'; input.dispatchEvent(new InputEvent('input', { bubbles:true })); })()`)
        const pending = await page.evaluate(`(() => { const list = document.querySelector('${scope} .session-list'); return { busy: list.getAttribute('aria-busy') === 'true', disabled: [...list.querySelectorAll('.session-row')].every(row => row.disabled), rows: Number(list.querySelector('[aria-setsize]')?.getAttribute('aria-setsize') ?? 0), title: document.querySelector('.top-bar__title')?.textContent ?? '' }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, busy: (decodeBoolean)(record["busy"]), disabled: (decodeBoolean)(record["disabled"]), rows: (decodeNumber)(record["rows"]), title: (decodeString)(record["title"]) } })
        expect(pending).toMatchObject({ busy: true, disabled: true, rows: residentRows })
        await page.evaluate(`document.querySelector('${scope} .session-row').click()`)
        expect(await page.evaluate(`document.querySelector('.top-bar__title')?.textContent ?? ''`)).toBe(pending.title)
        await Bun.sleep(140)
        expect(await page.evaluate(`document.querySelector('${scope} .session-list').getAttribute('aria-busy') === 'true' && [...document.querySelectorAll('${scope} .session-row')].every(row => row.disabled)`)).toBe(true)
        for (let attempt = 0; attempt < 1200 && await page.evaluate(`Number(document.querySelector('${scope} .session-list [aria-setsize]')?.getAttribute('aria-setsize') ?? 0)`) !== 1; attempt++) await Bun.sleep(25)
        expect(await page.evaluate(`document.querySelector('${scope} .session-list').getAttribute('aria-busy') === 'true'`)).toBe(false)
        expect(await page.evaluate(`document.querySelector('${scope} .session-row').disabled`)).toBe(false)
      }
    } finally { await page.close() }
  }, 90_000)

  test("keeps unchanged resident Sessions actionable during a delayed background reload", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) for (const reduced of [false, true]) {
        await page.setViewport(width!, height!)
        await page.setColorScheme(theme)
        await page.setReducedMotion(reduced)
        await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=sessions&inventoryCount=240&sessionListDelay=900`)
        for (let attempt = 0; attempt < 600 && await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`) !== 25; attempt++) await Bun.sleep(50)
        const initial = await page.evaluate(`(() => { window.backgroundRow = document.querySelector('.sessions-table__row'); return { requests: window.remoteInventoryReport().workspaceRequests, rows: Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0), busy: document.querySelector('.sessions-results').getAttribute('aria-busy'), enabled: !window.backgroundRow.querySelector('button').disabled }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, requests: (decodeNumber)(record["requests"]), rows: (decodeNumber)(record["rows"]), busy: (decodeNullable(decodeString))(record["busy"]), enabled: (decodeBoolean)(record["enabled"]) } })
        expect(initial).toMatchObject({ requests: 1, rows: 25, busy: "false", enabled: true })
        await page.evaluate(`window.remoteInvalidateSessions()`)
        for (let attempt = 0; attempt < 1500 && await page.evaluate(`window.remoteInventoryReport().workspaceRequests`, decodeNumber) <= initial.requests; attempt++) await Bun.sleep(20)
        const pending = await page.evaluate(`(() => ({ status: window.remoteInventoryReport().listStatus, rows: Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0), busy: document.querySelector('.sessions-results').getAttribute('aria-busy'), enabled: [...document.querySelectorAll('.sessions-table__select')].every(button => !button.disabled), connected: window.backgroundRow.isConnected }))()`)
        expect(pending).toEqual({ status: "ready", rows: 25, busy: "false", enabled: true, connected: true })
        await Bun.sleep(140)
        expect(await page.evaluate(`document.querySelector('.sessions-results').getAttribute('aria-busy') === 'false' && [...document.querySelectorAll('.sessions-table__select')].every(button => !button.disabled)`)).toBe(true)
        for (let attempt = 0; attempt < 1500 && await page.evaluate(`window.remoteInventoryReport().listStatus`) !== "ready"; attempt++) await Bun.sleep(20)
        expect(await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`)).toBeGreaterThanOrEqual(initial.rows)
        expect(await page.evaluate(`document.querySelector('.sessions-results').getAttribute('aria-busy') === 'false'`)).toBe(true)
      }
    } finally { await page.close() }
  }, 90_000)

  test("a second filter during row entry keeps the first result anchored on every frame", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.setReducedMotion(false)
      await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&inventoryCount=240&sessionListDelay=900`)
      const movement = await page.evaluate(`(async () => {
        const deadline = performance.now() + 15000
        const frame = async stage => {
          if (performance.now() >= deadline) throw new Error(stage + ': ' + JSON.stringify(window.remoteInventoryReport()))
          await new Promise(resolve => requestAnimationFrame(resolve))
        }
        while (!document.querySelector('.sessions-table[aria-rowcount="25"]') || window.providerAuthState().carouselSessions?.length !== 10) await frame('initial list')
        const root = document.querySelector('.workspace__scroll')
        const input = root.querySelector('.sessions-page input[type=search]')
        const filter = value => {
          input.value = value
          input.dispatchEvent(new InputEvent('input', { bubbles: true }))
        }
        filter('Inventory Session 140')
        const target = '.sessions-table__row[data-session-id="ses_inventory_140"]'
        while (!root.querySelector(target)) await frame('first filter')
        const row = root.querySelector(target)
        const top = () => row.getBoundingClientRect().top - root.getBoundingClientRect().top
        const positions = [top()]
        filter('Inventory Session 0')
        while (root.querySelector('.sessions-results[aria-busy="true"]')) {
          if (!row.isConnected || !row.querySelector('.sessions-table__select').disabled) throw new Error('Stale result was replaced or enabled')
          positions.push(top())
          await frame('second filter')
        }
        return { frames: positions.length, travel: Math.max(...positions) - Math.min(...positions) }
      })()`, decodeRecord)
      expect(decodeNumber(movement.frames)).toBeGreaterThan(2)
      expect(decodeNumber(movement.travel)).toBeLessThanOrEqual(2)
      expect(await page.evaluate(`!!document.querySelector('.sessions-table__row[data-session-id="ses_inventory_0"] .sessions-table__select:enabled')`)).toBe(true)
    } finally { await page.close() }
  }, 90_000)

  test("holds stale Sessions rows non-actionable and anchored until a delayed filter settles", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) for (const reduced of [false, true]) {
        await page.setViewport(width!, height!)
        await page.setColorScheme(theme)
        await page.setReducedMotion(reduced)
        await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=sessions&inventoryCount=240&sessionListDelay=900`)
        for (let attempt = 0; attempt < 600 && await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`) !== 25; attempt++) await Bun.sleep(50)
        for (let attempt = 0; attempt < 1200 && await page.evaluate(`window.providerAuthState?.().carouselSessions?.length ?? 0`) !== 10; attempt++) await Bun.sleep(25)
        for (let attempt = 0; attempt < 600 && !await page.evaluate(`window.remoteInventoryReport().listStatus === 'ready' && (window.providerAuthState().view?.messages.length ?? 0) > 0`); attempt++) await Bun.sleep(50)
        expect(await page.evaluate(`window.remoteInventoryReport().listStatus === 'ready' && (window.providerAuthState().view?.messages.length ?? 0) > 0`)).toBe(true)
        const before = await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.scrollTop = 180; window.staleRow = [...document.querySelectorAll('.sessions-table__row')].find(row => row.textContent.includes('Inventory Session 0')); return { height: document.querySelector('.sessions-results').getBoundingClientRect().height, scrollHeight: root.scrollHeight, top: window.staleRow.getBoundingClientRect().top }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), scrollHeight: (decodeNumber)(record["scrollHeight"]), top: (decodeNumber)(record["top"]) } })
        await page.evaluate(`(() => { const input = document.querySelector('.sessions-page input[type=search]'); input.value = 'Inventory Session 0'; input.dispatchEvent(new InputEvent('input', { bubbles:true })); })()`)
        for (const delay of [0, 140, 360]) {
          if (delay > 0) await Bun.sleep(delay)
          const pending = await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); const results = document.querySelector('.sessions-results'); return { rows: Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0), connected: window.staleRow.isConnected, busy: results.getAttribute('aria-busy') === 'true', disabled: [...results.querySelectorAll('.sessions-table__select')].every(button => button.disabled), height: results.getBoundingClientRect().height, scrollHeight: root.scrollHeight, top: window.staleRow.getBoundingClientRect().top }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, rows: (decodeNumber)(record["rows"]), connected: (decodeBoolean)(record["connected"]), busy: (decodeBoolean)(record["busy"]), disabled: (decodeBoolean)(record["disabled"]), height: (decodeNumber)(record["height"]), scrollHeight: (decodeNumber)(record["scrollHeight"]), top: (decodeNumber)(record["top"]) } })
          expect(pending.rows).toBe(25)
          expect(pending.connected).toBe(true)
          expect(pending.busy).toBe(true)
          expect(pending.disabled).toBe(true)
          expect(await page.evaluate(`[...document.querySelectorAll('.sessions-page button')].some(button => button.textContent === 'Load older Sessions' && button.disabled)`)).toBe(true)
          expect(Math.abs(pending.height - before.height)).toBeLessThanOrEqual(2)
          expect(Math.abs(pending.scrollHeight - before.scrollHeight)).toBeLessThanOrEqual(2)
          expect(Math.abs(pending.top - before.top)).toBeLessThanOrEqual(2)
          if (theme === "light" && width === 390 && !reduced && delay === 140) console.info("inventory filter geometry", JSON.stringify({ before, pending }))
          await page.evaluate(`window.staleRow.querySelector('button').click()`)
          expect(await page.evaluate(`location.pathname`)).toBe("/remote/sessions")
        }
        for (let attempt = 0; attempt < 1200 && await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`) !== 1; attempt++) await Bun.sleep(25)
        expect(await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`)).toBe(1)
        expect(await page.evaluate(`window.staleRow.isConnected`)).toBe(true)
        expect(await page.evaluate(`document.querySelector('.sessions-results').getAttribute('aria-busy')`)).toBe("false")
        expect(await page.evaluate(`document.querySelector('.sessions-table__select').disabled`)).toBe(false)
      }
    } finally { await page.close() }
  }, 90_000)

  test("scrolls the Sessions sheet and finds a distant Session without loading intervening pages", async () => {
    if (!browser) throw new Error("Browser did not start")
    const page = await browser.openPage()
    try {
      await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=chat&inventoryCount=14501`)
      for (let attempt = 0; attempt < 300; attempt += 1) {
        if (await page.evaluate(`window.remoteInventoryReport?.().rows ?? 0`) === 25) break
        await Bun.sleep(100)
      }
      await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
      for (let attempt = 0; attempt < 600; attempt += 1) {
        if (await page.evaluate(`Number(document.querySelector('.overlay--sessions-sheet[open] .session-list [aria-setsize]')?.getAttribute('aria-setsize') ?? 0)`) === 25) break
        await Bun.sleep(50)
      }
      expect(await page.evaluate(`Number(document.querySelector('.overlay--sessions-sheet[open] .session-list [aria-setsize]')?.getAttribute('aria-setsize') ?? 0)`)).toBe(25)
      expect(await page.evaluate(`document.querySelector('.top-bar__title')?.textContent ?? ''`)).toContain("Stream remote output safely")
      await page.evaluate(`(() => { const root = document.querySelector('.overlay--sessions-sheet[open] .sessions-drawer__list'); root.tabIndex = 0; root.focus(); })()`)
      await page.pressKey("End", "End", 35)
      for (let attempt = 0; attempt < 600; attempt += 1) {
        if (await page.evaluate(`window.remoteInventoryReport().workspaceRequests`, decodeNumber) >= 2) break
        await Bun.sleep(50)
      }
      expect(await page.evaluate(`window.remoteInventoryReport().workspaceRequests`)).toBe(2)
      await page.evaluate(`(() => { const input = document.querySelector('.overlay--sessions-sheet[open] input[type=search]'); input.value = 'Inventory Session 14000'; input.dispatchEvent(new InputEvent('input', { bubbles: true })); })()`)
      for (let attempt = 0; attempt < 600; attempt += 1) {
        if (await page.evaluate(`document.querySelector('.overlay--sessions-sheet[open] .session-row')?.textContent?.includes('Inventory Session 14000') ?? false`)) break
        await Bun.sleep(50)
      }
      expect(await page.evaluate(`Number(document.querySelector('.overlay--sessions-sheet[open] .session-list [aria-setsize]')?.getAttribute('aria-setsize') ?? 0)`)).toBe(1)
      expect(await page.evaluate(`document.querySelector('.top-bar__title')?.textContent ?? ''`)).toContain("Stream remote output safely")
    } finally {
      await page.close()
    }
  }, 90_000)

  test("renders one backend workspace page, advances on scroll without growing the DOM, and switches groups", async () => {
    if (!browser) throw new Error("Browser did not start")
    const page = await browser.openPage()
    try {
      await openInventory(page, `http://127.0.0.1:${port}/verify/remote.html?view=sessions&inventoryCount=14501`)
      for (let attempt = 0; attempt < 300; attempt += 1) {
        if (await page.evaluate(`window.remoteInventoryReport?.().rows ?? 0`) === 25) break
        await Bun.sleep(100)
      }
      expect(await page.evaluate(`window.remoteInventoryReport()`)).toMatchObject({ workspaceRequests: 1, rows: 25, groups: 2, next: true })
      for (let attempt = 0; attempt < 600 && await page.evaluate(`window.providerAuthState?.().carouselSessions?.length ?? 0`) !== 10; attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`window.providerAuthState?.().carouselSessions?.length ?? 0`)).toBe(10)
      expect(await page.evaluate(`window.remoteInventoryReport().inputs.filter(input => input.workspace === undefined).map(input => ({ status: input.status, limit: input.limit }))`)).toEqual([
        { status: "waiting", limit: 10 }, { status: "running", limit: 10 }, { status: "idle", limit: 10 },
      ])
      expect(await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`)).toBe(25)
      await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.tabIndex = 0; root.focus(); })()`)
      await page.pressKey("End", "End", 35)
      for (let attempt = 0; attempt < 600; attempt += 1) {
        if (await page.evaluate(`window.remoteInventoryReport().workspaceRequests`, decodeNumber) >= 2) break
        await Bun.sleep(50)
      }
      expect(await page.evaluate(`window.remoteInventoryReport().workspaceRequests`)).toBe(2)
      for (let index = 0; index < 8; index += 1) {
        await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.scrollTop = root.scrollHeight; root.dispatchEvent(new WheelEvent('wheel', { deltaY: 250, bubbles: true })); })()`)
        await Bun.sleep(60)
      }
      expect(await page.evaluate(`window.remoteInventoryReport().workspaceRequests`)).toBeGreaterThanOrEqual(5)
      expect(await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`)).toBeLessThanOrEqual(76)
      expect(await page.evaluate(`[...document.querySelectorAll('.sessions-table__row')].filter(row => row.textContent.includes('Stream remote output safely')).length`)).toBeLessThanOrEqual(1)
      expect(await page.evaluate(`(() => { const rows = [...document.querySelectorAll('.sessions-table__row')]; return new Set(rows.map(row => row.getAttribute('aria-rowindex'))).size === rows.length && rows.length < 40 })()`)).toBe(true)
      const before = await page.evaluate(`window.remoteInventoryReport().firstListed`)
      await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.scrollTop = 0; root.dispatchEvent(new WheelEvent('wheel', { deltaY: -250, bubbles: true })); })()`)
      for (let attempt = 0; attempt < 600; attempt += 1) {
        if (await page.evaluate(`window.remoteInventoryReport().firstListed`) !== before) break
        await Bun.sleep(50)
      }
      expect(await page.evaluate(`window.remoteInventoryReport().firstListed`)).not.toBe(before)
      expect(await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`)).toBeLessThanOrEqual(76)
      expect(await page.evaluate(`[...document.querySelectorAll('.sessions-table__row')].filter(row => row.textContent.includes('Stream remote output safely')).length`)).toBeLessThanOrEqual(1)
      await chooseWorkspace(page, "other")
      for (let attempt = 0; attempt < 600; attempt += 1) {
        if (await page.evaluate(`document.querySelector('.sessions-table__row')?.textContent?.includes('Inventory Session 1') ?? false`)) break
        await Bun.sleep(50)
      }
      expect(await page.evaluate(`Number(document.querySelector('.sessions-table')?.getAttribute('aria-rowcount') ?? 0)`)).toBe(25)
      expect(await page.evaluate(`document.querySelector('.sessions-table__row')?.textContent ?? ''`)).toContain("Inventory Session 1")
    } finally {
      await page.close()
    }
  }, 90_000)
})
