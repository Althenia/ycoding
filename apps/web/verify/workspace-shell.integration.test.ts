import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"
import { join } from "node:path"

const port = 4276
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  if (!await ready()) server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 300 && !await ready(); attempt += 1) await Bun.sleep(100)
  if (!await ready()) throw new Error("Vite did not start the workspace fixture")
  browser = await launchBrowser(browserPath, 1440, 900)
  const page = await requireBrowser().openPage()
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
  await page.evaluate(`new Promise(resolve => { const check = () => document.querySelector('.top-bar__switcher') ? resolve(true) : requestAnimationFrame(check); check() })`)
  await page.close()
}, 90_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 90_000)

describe("quiet workspace", () => {
  test("UI correction: waiting, running and pinned Sessions keep activity priority inside workspace groups", async () => {
    const page = await requireBrowser().openPage()
    try {
      const groups = (panel: string) => `(() => { let group=''; return [...document.querySelectorAll('${panel} .session-list__row')].map(row => { if (row.classList.contains('session-list__group')) { group=row.textContent.trim(); return group } const session=row.querySelector('[data-session-id]'); return session ? group + ':' + session.dataset.sessionId : '' }).filter(Boolean) })()`
      const dir = "Bound · /workspace/ycoding"
      const expected = [`ycodingWaiting · ${dir}`, `ycodingWaiting · ${dir}:ses_fixture`, `ycodingRunning · ${dir}`, `ycodingRunning · ${dir}:ses_running`, `ycodingIdle · ${dir}`, `ycodingIdle · ${dir}:ses_idle_pinned`, "No projectArchived · Bound", "No projectArchived · Bound:ses_archived"]
      for (const [width, height] of [[1440, 900], [390, 844]] as const) {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&priorityPins=1`)
        await openSheet(page)
        await until(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_idle_pinned"]') !== null && document.querySelector('.overlay--sessions-sheet .session-filters button')?.getAttribute('aria-label') === 'All 4'`)
        expect(await page.evaluate(`document.querySelectorAll('.overlay--sessions-sheet .session-panel__summary, .overlay--sessions-sheet .session-panel__workspace, .overlay--sessions-sheet .pane__head--sessions').length`)).toBe(0)
        expect(await page.evaluate(groups('.overlay--sessions-sheet'))).toEqual(expected)
        if (width === 1440) {
          await page.evaluate(`window.remoteOfflineInventory()`)
          await until(page, `document.querySelector('.overlay--sessions-sheet .panel__note')?.textContent?.includes('Last session list')`)
          await page.evaluate(`(() => { const list=document.querySelector('.overlay--sessions-sheet .sessions-drawer__list'); list.scrollTop=list.scrollHeight })()`)
          await until(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_archived"]') !== null`)
          expect(await page.evaluate(groups('.overlay--sessions-sheet'))).toEqual(expected)
        }
      }
    } finally { await page.close() }
  }, 90_000)

  test("UI correction: Ctrl and Cmd K open the palette on desktop and phone", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.top-bar__switcher') !== null`)
      for (const width of [1440, 390]) {
        await page.setViewport(width, 900)
        for (const modifier of ["ctrlKey", "metaKey"]) {
          await page.evaluate(`document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ${modifier}: true, bubbles: true, cancelable: true }))`)
          await until(page, `document.querySelector('dialog.overlay--command-palette[open]') !== null`)
          await until(page, `document.activeElement === document.getElementById('command-palette-input')`)
          await page.pressEscape()
          await until(page, `document.querySelector('dialog.overlay--command-palette') === null`)
        }
      }
    } finally { await page.close() }
  }, 90_000)

  test("UI correction: context hierarchy distinguishes measured window from estimate", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&theme=dark`)
      await until(page, `document.querySelector('.companion-context-trigger') !== null`)
      await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
      await until(page, `document.querySelector('#companion-context:not([hidden]) .companion__context-total') !== null`)
      const typography = await page.evaluate(`(() => { const context=document.querySelector('#companion-context'), style = selector => { const s=getComputedStyle(context.querySelector(selector)); return { fontSize:s.fontSize,fontWeight:s.fontWeight,color:s.color,fontFamily:s.fontFamily.replaceAll('"','') } }, total=context.querySelector('.companion__context-total').getBoundingClientRect(), capacity=context.querySelector('.companion__context-capacity').getBoundingClientRect(); return { total:style('.companion__context-total'), capacity:style('.companion__context-capacity'), eyebrow:{ fontFamily:getComputedStyle(context.querySelector('.companion__context-eyebrow')).fontFamily.replaceAll('"',''), textTransform:getComputedStyle(context.querySelector('.companion__context-eyebrow')).textTransform }, primary:getComputedStyle(context).color, mono:getComputedStyle(context).getPropertyValue('--yc-font-mono').trim().replaceAll('"',''), sans:getComputedStyle(context).getPropertyValue('--yc-font-sans').trim().replaceAll('"',''), totalText:context.querySelector('.companion__context-total').textContent, capacityText:context.querySelector('.companion__context-capacity').textContent, eyebrowText:context.querySelector('.companion__context-eyebrow').textContent, summaryText:context.querySelector('.rl-context-summary').textContent, summaryFont:getComputedStyle(context.querySelector('.rl-context-summary')).fontFamily.replaceAll('"',''), oneRow: capacity.left >= total.right && capacity.top < total.bottom, count:context.querySelectorAll('.companion__context-bar-segment').length, rows:context.querySelectorAll('.companion__context-swatch').length } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, total: ((value: unknown) => { const record = decodeRecord(value); return { ...record, fontSize: (decodeString)(record["fontSize"]), fontWeight: (decodeString)(record["fontWeight"]), color: (decodeString)(record["color"]), fontFamily: (decodeString)(record["fontFamily"]) } })(record["total"]), capacity: ((value: unknown) => { const record = decodeRecord(value); return { ...record, fontSize: (decodeString)(record["fontSize"]), fontWeight: (decodeString)(record["fontWeight"]), color: (decodeString)(record["color"]), fontFamily: (decodeString)(record["fontFamily"]) } })(record["capacity"]), eyebrow: ((value: unknown) => { const record = decodeRecord(value); return { ...record, fontFamily: (decodeString)(record["fontFamily"]), textTransform: (decodeString)(record["textTransform"]) } })(record["eyebrow"]), primary: (decodeString)(record["primary"]), mono: (decodeString)(record["mono"]), sans: (decodeString)(record["sans"]), totalText: (decodeString)(record["totalText"]), capacityText: (decodeString)(record["capacityText"]), eyebrowText: (decodeString)(record["eyebrowText"]), summaryText: (decodeString)(record["summaryText"]), summaryFont: (decodeString)(record["summaryFont"]), oneRow: (decodeBoolean)(record["oneRow"]), count: (decodeNumber)(record["count"]), rows: (decodeNumber)(record["rows"]) } })
      expect({ ...typography.total, color: typography.total.color === typography.capacity.color }).toEqual({ fontSize: "16px", fontWeight: "500", color: false, fontFamily: typography.mono })
      expect(typography.capacity.fontSize).toBe("12px")
      expect(typography.capacity.fontFamily).toBe(typography.mono)
      expect(typography.capacity.color).not.toBe(typography.primary)
      expect(typography.eyebrow.fontFamily.replaceAll('"', '')).toStartWith("Geist Pixel Square,")
      expect(typography.eyebrow.textTransform).toBe("none")
      expect(typography.eyebrowText).toBe("Active window")
      expect(typography.totalText).toBe("24K")
      expect(typography.capacityText).toBe("/ 128K tokens")
      expect(typography.summaryText).toBe("104,000 remaining · 19% used")
      expect(typography.summaryFont).toBe(typography.sans)
      expect(typography.oneRow).toBe(true)
      expect([typography.count, typography.rows]).toEqual([7, 7])
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&theme=dark`)
      await until(page, `document.querySelector('.companion-context-trigger') !== null`)
      await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
      await until(page, `document.querySelector('#companion-context:not([hidden]) .companion__context-total') !== null`)
      expect(await page.evaluate(`(() => { const context=document.querySelector('#companion-context'), sheet=document.querySelector('#session-companion-panel'), total=context.querySelector('.companion__context-total').getBoundingClientRect(), capacity=context.querySelector('.companion__context-capacity').getBoundingClientRect(); return document.documentElement.scrollWidth <= innerWidth && sheet.scrollWidth <= sheet.clientWidth && context.scrollWidth <= context.clientWidth && capacity.left >= total.right && capacity.top < total.bottom && capacity.right <= sheet.getBoundingClientRect().right })()`)).toBe(true)
    } finally { await page.close() }
  }, 90_000)

  test("UI correction: dark phone chat does not overflow horizontally", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&theme=dark`)
      await until(page, `document.querySelector('.composer-resident textarea') !== null`)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth && document.querySelector('.workspace__main').getBoundingClientRect().right <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }, 90_000)

  test("UI correction: composer names creation and existing Session actions separately", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.composer-resident:not([inert]) .mini-composer__send') !== null`)
      expect(await page.evaluate(`document.querySelector('.composer-resident:not([inert]) .mini-composer__send').getAttribute('aria-label')`)).toBe("Send prompt")
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet .new-session__trigger:not([disabled])') !== null`)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').click()`)
      await until(page, `document.querySelector('.new-session-composer:not([inert]) .mini-composer__send') !== null`)
      expect(await page.evaluate(`document.querySelector('.new-session-composer:not([inert]) .mini-composer__send').getAttribute('aria-label')`)).toBe("New chat")
    } finally { await page.close() }
  }, 90_000)

  test("daily spend table displays unavailable costs without hiding known costs", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage`)
      await until(page, `document.querySelector('.usage-chart__head button[aria-controls="usage-daily-table"]') !== null`)
      await page.evaluate(`document.querySelector('.usage-chart__head button[aria-controls="usage-daily-table"]').click()`)
      await until(page, `document.querySelectorAll('#usage-daily-table tbody tr').length === 30`)
      const costs = await page.evaluate(`[...document.querySelectorAll('#usage-daily-table tbody tr td:first-of-type')].map(cell => cell.textContent.trim())`, decodeArray(decodeString))
      expect(costs).toContain("—")
      expect(costs.some((cost) => cost.startsWith("$"))).toBe(true)
    } finally { await page.close() }
  }, 90_000)

  test("captured changes header shares one row and expands full width", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.file-change-card__view') !== null`)
      expect(await page.evaluate(`(() => { const card=document.querySelector('.file-change-card'), summary=card.querySelector('.file-change-card__summary').getBoundingClientRect(), view=card.querySelector('.file-change-card__view').getBoundingClientRect(); return summary.top < view.bottom && view.top < summary.bottom && view.height >= 44 })()`)).toBe(true)
      await page.evaluate(`document.querySelector('.file-change-card__summary').click()`)
      expect(await page.evaluate(`(() => { const card=document.querySelector('.file-change-card'), files=card.querySelector('.file-change-card__files'); return !files.hidden && Math.abs(files.getBoundingClientRect().width - card.getBoundingClientRect().width) < 1 })()`)).toBe(true)
    } finally { await page.close() }
  }, 90_000)

  test("Sessions sheet labels, row actions and running Session remain independently visible", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 1000)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_running"]') !== null`)
      const layout = await page.evaluate(`(() => { const sheet = document.querySelector('.overlay--sessions-sheet'), root = sheet.querySelector('.sessions-drawer__list'), chips = [...sheet.querySelectorAll('.session-filters__option')], box = e => e.getBoundingClientRect(), text = e => { const range = document.createRange(); range.selectNodeContents(e); return range.getBoundingClientRect() }, hit = (a,b) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom, rows = [...sheet.querySelectorAll('.session-row')], running = box(sheet.querySelector('[data-session-id="ses_running"] .session-row__name')), viewport = box(root); return { filters: chips.every((e,i) => chips.slice(i+1).every(other => !hit(box(e),box(other))) && e.scrollWidth <= e.clientWidth), spacing: chips.slice(1).every((e,i) => text(e).left - text(chips[i]).right >= 4), pins: sheet.querySelectorAll('.session-pin__button').length === 0, rows: rows.every(row => box(row).width >= box(root).width - 40), heights: rows.every(row => box(row).height >= 36), running: running.top >= viewport.top - 1 && running.bottom <= viewport.bottom + 1 } })()`)
      expect(layout).toEqual({ filters: true, spacing: true, pins: true, rows: true, heights: true, running: true })
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').click()`)
      await until(page, `location.pathname === '/remote' && document.querySelector('.overlay--sessions-sheet') === null`)
    } finally { await page.close() }
  }, 90_000)

  test("open companion leaves title unobstructed and styles its context", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 1000)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.companion-context-trigger') !== null`)
      const closedHeight = await page.evaluate(`document.querySelector('.top-bar').getBoundingClientRect().height`, decodeNumber)
      await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
      await until(page, `document.querySelector('#companion-context:not([hidden]) .companion__context-total') !== null`)
      const layout = await page.evaluate(`(() => { const title = document.querySelector('.top-bar__title'), r = title.getBoundingClientRect(), hit = document.elementFromPoint(r.left + Math.min(70,r.width-2),r.top+r.height/2), body = document.querySelector('#companion-context .rl-context-summary'); return { titleHit: title.contains(hit), bodyStyled: parseFloat(getComputedStyle(body).fontSize) < 16 } })()`)
      expect(layout).toEqual({ titleHit: true, bodyStyled: true })
      expect(await page.evaluate(`document.querySelector('.companion__context-eyebrow')?.textContent`)).toBe("Active window")
      expect(await page.evaluate(`document.querySelectorAll('.companion__context-bar .companion__context-bar-segment').length`)).toBe(7)
      expect(await page.evaluate(`document.querySelectorAll('.companion__context-breakdown .companion__context-swatch').length`)).toBe(7)
      expect(await page.evaluate(`[...document.querySelectorAll('.companion__context-row dt')].map((element) => element.textContent.trim())`)).toEqual(["System", "Tools", "User", "Assistant", "Reasoning", "Tool calls", "Other"])
      expect(await page.evaluate(`(() => { const segments = [...document.querySelectorAll('.companion__context-bar-segment')]; return segments.map((segment) => Number.parseFloat(getComputedStyle(segment).flexGrow)).join(',') === '3200,4800,2400,4600,3000,5200,800' })()`)).toBe(true)
      const breakdown = await page.evaluate(`[...document.querySelectorAll('#companion-context .companion__context-row')].map((row) => [...row.querySelectorAll('dd')].map((value) => value.textContent.trim()))`, decodeArray(decodeArray(decodeString)))
      expect(breakdown[0]).toEqual(["3,200", "13.3%"])
      expect(breakdown[5]).toEqual(["5,200", "21.7%"])
      expect(await page.evaluate(`(() => { const rows = [...document.querySelectorAll('#companion-context .companion__context-row')]; return [0, 1].every((column) => new Set(rows.map((row) => Math.round(row.querySelectorAll('dd')[column].getBoundingClientRect().right))).size === 1) })()`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('#companion-context')?.innerText ?? ''`)).toContain("Estimated input breakdown by category, separate from provider-reported window tokens and cumulative spend.")
      expect(await page.evaluate(`document.querySelector('.top-bar').getBoundingClientRect().height`)).toBeLessThanOrEqual(closedHeight + 8)
    } finally { await page.close() }
  }, 90_000)

  test("composer keeps model in the action row and agent and autonomy in the desktop status footer", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 1000)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.composer .session-status__autonomous-trigger') !== null && document.querySelector('#session-companion-panel .reader-panel__collapse') !== null`)
      await page.evaluate(`document.querySelector('#session-companion-panel .reader-panel__collapse').click()`)
      await until(page, `document.querySelector('#session-companion-panel') === null && document.querySelector('[aria-label="Open Team"]')?.getAttribute('aria-expanded') === 'false'`)
      const measureLayout = () => page.evaluate(`(() => {
        const root = document.querySelector('.composer')
        const visibleHit = (el) => {
          if (!el) return false
          const style = getComputedStyle(el)
          if (style.display === 'none' || style.visibility === 'hidden' || style.pointerEvents === 'none') return false
          const r = el.getBoundingClientRect()
          if (r.width <= 0 || r.height <= 0 || r.left < 0 || r.right > innerWidth || r.top < 0 || r.bottom > innerHeight) return false
          const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2)
          return hit !== null && (el.contains(hit) || hit.closest('button') === el)
        }
        const onOneRow = (selectors) => {
          const els = selectors.map(s => root.querySelector(s))
          if (!els.every(visibleHit)) return false
          const rects = els.map(el => el.getBoundingClientRect())
          return Math.max(...rects.map(r => r.top)) < Math.min(...rects.map(r => r.bottom))
        }
        const add = root.querySelector('button[aria-label="Add to conversation"]')?.getBoundingClientRect()
        const model = root.querySelector('.model-control__trigger')?.getBoundingClientRect()
        const sessions = root.querySelector('.composer__sessions')?.getBoundingClientRect()
        return {
          composerWidth: root.getBoundingClientRect().width,
          metadataRow: onOneRow(['.mini-picker__trigger', '.session-status__autonomous-trigger']),
          actionRow: onOneRow(['button[aria-label="Add to conversation"]', '.model-control__trigger', '.composer__sessions', '.mini-composer__send']),
          modelBetweenAddAndSessions: Boolean(add && model && sessions && add.right <= model.left + 1 && model.right <= sessions.left + 1),
        }
      })()`, (value: unknown) => {
        const record = decodeRecord(value)
        return {
          composerWidth: decodeNumber(record["composerWidth"]),
          metadataRow: decodeBoolean(record["metadataRow"]),
          actionRow: decodeBoolean(record["actionRow"]),
          modelBetweenAddAndSessions: decodeBoolean(record["modelBetweenAddAndSessions"]),
        }
      })
      const wide = await measureLayout()
      expect({ metadataRow: wide.metadataRow, actionRow: wide.actionRow, modelBetweenAddAndSessions: wide.modelBetweenAddAndSessions }).toEqual({ metadataRow: true, actionRow: true, modelBetweenAddAndSessions: true })
      expect(await page.evaluate(`document.querySelector('.workspace__main .session-status__modes, .workspace__main .session-status__active-goal') === null`)).toBe(true)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      await until(page, `document.querySelector('#session-companion-panel') !== null && document.querySelector('#session-companion-panel').getAnimations().length === 0`)
      const details = await page.evaluate(`document.querySelector('#session-companion-panel').innerText + ' ' + document.querySelector('.composer .session-status__autonomous-trigger').getAttribute('aria-label')`)
      expect(details).toContain('Permissions Auto')
      expect(details).toContain('Guardrails Auto')
      expect(details).toContain('Goal active · Ship the remote workspace')
      const narrowed = await measureLayout()
      expect(narrowed.composerWidth).toBeLessThan(wide.composerWidth)
      expect({ metadataRow: narrowed.metadataRow, actionRow: narrowed.actionRow, modelBetweenAddAndSessions: narrowed.modelBetweenAddAndSessions }).toEqual({ metadataRow: true, actionRow: true, modelBetweenAddAndSessions: true })
    } finally { await page.close() }
  }, 90_000)

  test("phone composer keeps primary selectors together and details in the companion", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.composer__mobile-trigger') !== null && document.querySelector('.session-status__goal-trigger') !== null`)
      await page.evaluate(`document.querySelector('.composer-toolbar__more').click()`)
      await until(page, `document.querySelector('.composer-toolbar__more')?.getAttribute('aria-expanded') === 'true'`)
      const result = await page.evaluate(`(() => { const more=document.querySelector('.composer-toolbar__more'), panel=document.getElementById(more.getAttribute('aria-controls')), visible = e => !!e && e.getClientRects().length > 0 && !e.closest('[inert]'), mobile=document.querySelector('.composer .composer__mobile-trigger'); return { primary: visible(mobile) && !panel.contains(mobile), controls: ['.session-status__autonomous-trigger','.session-status__goal-trigger'].every(s => visible(panel.querySelector(s))), detailsAbsent: !document.querySelector('.session-status__modes,.session-status__active-goal') } })()`)
      expect(result).toEqual({ primary: true, controls: true, detailsAbsent: true })
      await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
      await until(page, `document.querySelector('#session-companion-panel .session-status__active-goal') !== null`)
      const text = await page.evaluate(`document.querySelector('#session-companion-panel').innerText + ' ' + document.querySelector('.composer .session-status__autonomous-trigger').getAttribute('aria-label')`)
      expect(text).toContain('Permissions Auto')
      expect(text).toContain('Guardrails Auto')
      expect(text).toContain('Goal · Active')
    } finally { await page.close() }
  }, 90_000)

  test("Usage range text and refresh fit their buttons", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage&acceptedPreview=1`)
      await until(page, `document.querySelector('.usage-refresh') !== null && document.querySelector('[aria-label="Usage range"]') !== null`)
      const fits = await page.evaluate(`(() => { const range = [...document.querySelectorAll('[aria-label="Usage range"] button')], refresh = document.querySelector('.usage-refresh'), buttons = [...range, refresh]; return buttons.every(e => { const r=e.getBoundingClientRect(), g=document.createRange(); g.selectNodeContents(e); const t=g.getBoundingClientRect(); return t.left >= r.left && t.right <= r.right && t.top >= r.top && t.bottom <= r.bottom && t.height <= parseFloat(getComputedStyle(e).lineHeight) + 2 }) && new Set(range.map(e => e.getBoundingClientRect().top)).size === 1 })()`)
      expect(fits).toBe(true)
    } finally { await page.close() }
  }, 90_000)
  test("Sessions sheet children and search stay inside the sheet", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet .session-list') !== null`)
      const bounds = await page.evaluate(`(() => { const sheet = document.querySelector('.overlay--sessions-sheet .overlay__surface') ?? document.querySelector('.overlay--sessions-sheet'), right = sheet.getBoundingClientRect().right; return { over: [...sheet.querySelectorAll('*')].filter(e => e.getClientRects().length && e.getBoundingClientRect().right > right + 0.5).map(e => e.className) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, over: (decodeArray(decodeString))(record["over"]) } })
      expect(bounds.over).toEqual([])
    } finally { await page.close() }
  }, 90_000)

  test("phone composer controls have separate hit targets and a compact header", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.composer__mobile-trigger') !== null && document.querySelector('.companion-context-trigger') !== null`)
      await page.evaluate(`document.querySelector('.composer-toolbar__more').click()`)
      const result = await page.evaluate(`(() => { const goal = document.querySelector('.session-status__goal-trigger'), attach = document.querySelector('button[aria-label="Add to conversation"]'), mobile = document.querySelector('.composer__mobile-trigger'), header = document.querySelector('.top-bar'), switcher = document.querySelector('.top-bar__switcher'), title = document.querySelector('.top-bar__title'), context = document.querySelector('.companion-context-trigger'); const g = goal.getBoundingClientRect(), a = attach.getBoundingClientRect(), m = mobile.getBoundingClientRect(), s = switcher.getBoundingClientRect(); return { goalHit: document.elementFromPoint(g.x + g.width / 2, g.y + g.height / 2)?.closest('button')?.getAttribute('aria-label'), overlap: a.left < m.right && a.right > m.left && a.top < m.bottom && a.bottom > m.top, headerHeight: header.getBoundingClientRect().height, switcherWidth: s.width, switcherHeight: s.height, titleText: title.textContent?.trim() ?? '', context: context.getBoundingClientRect().height, disclosure: document.body.innerText.includes('browser cannot read host paths') } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, goalHit: (decodeString)(record["goalHit"]), overlap: (decodeBoolean)(record["overlap"]), headerHeight: (decodeNumber)(record["headerHeight"]), switcherWidth: (decodeNumber)(record["switcherWidth"]), switcherHeight: (decodeNumber)(record["switcherHeight"]), titleText: (decodeString)(record["titleText"]), context: (decodeNumber)(record["context"]), disclosure: (decodeBoolean)(record["disclosure"]) } })
      expect(result.goalHit).toBe("Goal active")
      expect(result.overlap).toBe(false)
      expect(result.headerHeight).toBeLessThanOrEqual(54)
      expect(result.switcherWidth).toBeGreaterThanOrEqual(44)
      expect(result.switcherHeight).toBeGreaterThanOrEqual(44)
      expect(result.titleText.length).toBeGreaterThan(0)
      expect(result.context).toBeLessThanOrEqual(44)
      expect(result.disclosure).toBe(true)
    } finally { await page.close() }
  }, 90_000)

  test("phone companion is named and offers one back action", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('[aria-label="Open Team"]') !== null`)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      await until(page, `document.querySelector('#session-companion-panel') !== null`)
      expect(await page.evaluate(`document.querySelector('#session-companion-panel').getAttribute('aria-label')`)).toBe("Session companion")
      expect(await page.evaluate(`[...document.querySelectorAll('#session-companion-panel button')].some(button => button.textContent.includes('Back to chat'))`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('#session-companion-panel :is(.companion__back, .companion__close)').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelectorAll('#session-companion-panel .team-view__header').length`)).toBe(0)
      expect(await page.evaluate(`[...document.querySelectorAll('#session-companion-panel strong')].filter(e => e.textContent.trim().toLowerCase() === 'session companion' && e.getClientRects().length).length`)).toBe(0)
    } finally { await page.close() }
  }, 90_000)

  test("desktop composer and title remain contained with the companion open", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.mini-composer__input-wrap') !== null`)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      await until(page, `document.querySelector('#session-companion-panel') !== null`)
      const result = await page.evaluate(`(() => { const box = document.querySelector('.composer').getBoundingClientRect(), controls = [...document.querySelectorAll('.composer button[aria-label="Add to conversation"], .composer .mini-composer__send')]; return { inside: controls.length === 2 && controls.every(e => { const r = e.getBoundingClientRect(); return r.left >= box.left && r.right <= box.right && r.top >= box.top && r.bottom <= box.bottom }), identityWidth: document.querySelector('.top-bar__switcher').getBoundingClientRect().width } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, inside: (decodeBoolean)(record["inside"]), identityWidth: (decodeNumber)(record["identityWidth"]) } })
      expect(result.inside).toBe(true)
      expect(result.identityWidth).toBeGreaterThanOrEqual(140)
    } finally { await page.close() }
  }, 90_000)

  test("new chat keeps its compact heading, repository bar, and phone summary within the phone viewport", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.top-bar__switcher') !== null`)
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet .new-session__trigger:not([disabled])') !== null`)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').click()`)
      await until(page, `document.querySelector('.new-session-composer .new-session-composer__headline') !== null`)
      const result = await page.evaluate(`(() => { const header = document.querySelector('.new-session-composer .focus-scenery'), headline = header.querySelector('.new-session-composer__headline'), children = [...header.children].map(e => e.getBoundingClientRect()); return { hasHeading: (headline?.textContent?.trim() ?? '').length > 0, noBrand: !header.querySelector('.new-session-composer__brand'), overflow: children.some(r => r.left < 0 || r.right > innerWidth) } })()`)
      expect(result).toEqual({ hasHeading: true, noBrand: true, overflow: false })
      const copy = await page.evaluate(`(() => { const section = document.querySelector('.new-session-composer'), repo = section.querySelector('.new-session-composer__repository'), helper = section.querySelector('.new-session-composer__helper'), summary = section.querySelector('.composer__mobile-trigger'), sectionRect = section.getBoundingClientRect(), repoRect = repo.getBoundingClientRect(), helperRect = helper.getBoundingClientRect(); return { helperAligned: getComputedStyle(helper).textAlign === 'start', singleHelper: section.querySelectorAll('.new-session-composer__helper').length === 1, repoFits: repoRect.left >= 0 && repoRect.right <= innerWidth, summaryFits: !!summary && summary.scrollWidth <= summary.clientWidth && summary.getBoundingClientRect().height >= 44, helperVisible: helperRect.height > 0 && helperRect.right <= innerWidth, noOverflow: document.documentElement.scrollWidth <= innerWidth, sectionWidthOk: sectionRect.width <= innerWidth } })()`)
      expect(copy).toEqual({ helperAligned: true, singleHelper: true, repoFits: true, summaryFits: true, helperVisible: true, noOverflow: true, sectionWidthOk: true })
    } finally { await page.close() }
  }, 90_000)
  test("pinned Session status and pin remain on one desktop row", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 1000)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&acceptedPreview=1`)
      await until(page, `document.querySelector('.sessions-table__row .sessions-table__heading .visually-hidden') !== null`)
      const inline = await page.evaluate(`(() => { const row=document.querySelector('.sessions-table__row:has(.sessions-table__heading .visually-hidden)'), status=row.querySelector('.sessions-table__status .chip').getBoundingClientRect(), pin=row.querySelector('.sessions-table__heading .visually-hidden').previousElementSibling.getBoundingClientRect(); return status.top < pin.bottom && pin.top < status.bottom })()`)
      expect(inline).toBe(true)
    } finally { await page.close() }
  }, 90_000)

  test("phone Sessions heading clears its header and pinned actions stay compact", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&acceptedPreview=1`)
      await until(page, `document.querySelector('.sessions-page h1') !== null && document.querySelector('.sessions-table__row .session-actions__button') !== null`)
      const result = await page.evaluate(`(() => { const h = document.querySelector('.sessions-page h1').getBoundingClientRect(), header = document.querySelector('.app-header').getBoundingClientRect(); return { top: h.top, headerBottom: header.bottom, projects: !!document.querySelector('.sessions-page a[href="/remote/projects"]'), pins: [...document.querySelectorAll('.sessions-table__row .session-actions__button')].map(e => getComputedStyle(e).backgroundColor) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), headerBottom: (decodeNumber)(record["headerBottom"]), projects: (decodeBoolean)(record["projects"]), pins: (decodeArray(decodeString))(record["pins"]) } })
      expect(result.top).toBeGreaterThanOrEqual(result.headerBottom)
      expect(result.projects).toBe(false)
      expect(new Set(result.pins).size).toBe(1)
    } finally { await page.close() }
  }, 90_000)
  test("workspace shows the Sessions sheet navigation and an overlay companion", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await openSheet(page)
      expect(await page.evaluate(`document.querySelectorAll('.workspace__rail, .activity-bar, .bottom-nav').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('.overlay--sessions-sheet .session-list__group').textContent.trim()`)).toContain('/workspace/ycoding')
      expect((await page.evaluate(`document.querySelector('.overlay--sessions-sheet').innerText`, decodeString)).toLowerCase()).not.toContain('needs action')
      expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations a:not([data-destination="chat"])')].map(link => new URL(link.href).pathname).sort()`, decodeArray(decodeString))).toEqual(["/remote/projects", "/remote/sessions", "/remote/settings", "/remote/usage", "/remote/workspaces"])
      await page.pressEscape()
      await until(page, `document.querySelector('.overlay--sessions-sheet') === null && document.activeElement?.classList.contains('top-bar__switcher')`)
      await page.evaluate(`(() => { const trigger = document.querySelector('[aria-label="Open Team"]'); trigger.focus(); trigger.click() })()`)
      await until(page, `document.querySelector('#session-companion-panel') !== null`)
      expect(await page.evaluate(`document.querySelector('#session-companion-panel').innerText`)).toContain('Activity')
      expect(await page.evaluate(`document.querySelector('#session-companion-panel').contains(document.activeElement)`)).toBe(true)
      await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`)
      await until(page, `document.activeElement?.getAttribute('aria-label') === 'Open Team'`)
    } finally { await page.close() }
  }, 90_000)

  for (const width of [390, 1440]) test(`Session companion tabs and dismissal remain keyboard operable at ${width}`, async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('[aria-label="Open Team"]') !== null`)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').focus(); document.querySelector('[aria-label="Open Team"]').click()`)
      await until(page, `document.querySelector('[aria-label="Session companion"] [role="tab"][aria-selected="true"]') !== null`)
      await page.evaluate(`document.querySelector('[aria-label="Session companion"] [role="tab"][aria-selected="true"]').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }))`)
      expect(await page.evaluate(`document.querySelector('[aria-label="Session companion"] [role="tab"][aria-selected="true"]').textContent.trim()`)).toBe("Running")
      await page.evaluate(`document.querySelector('[aria-label="Session companion"] [role="tab"][aria-selected="true"]').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }))`)
      expect(await page.evaluate(`document.querySelector('[aria-label="Session companion"] [role="tab"][aria-selected="true"]').textContent.trim()`)).toBe("Changes")
      expect(await page.evaluate(`document.activeElement === document.querySelector('[aria-label="Session companion"] [role="tab"][aria-selected="true"]')`)).toBe(true)
      await until(page, `document.querySelector('#session-companion-panel').getAnimations().length === 0`)
      if (width === 1440) expect(await page.evaluate(`document.querySelector('#session-companion-panel').getBoundingClientRect().width`)).toBe(Math.min(358, Math.floor(width * 0.45)))
      await page.pressEscape()
      await until(page, `document.querySelector('[aria-label="Open Team"]').getAttribute('aria-expanded') === 'false'`)
      await until(page, `document.activeElement === document.querySelector('[aria-label="Open Team"]')`)
    } finally { await page.close() }
  }, 90_000)

  test("new chat is accessible on phone and explains its workspace boundary", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.top-bar__switcher') !== null`)
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet .new-session__trigger:not([disabled])') !== null`)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').click()`)
      await until(page, `document.querySelector('.new-session-composer .new-session-composer__helper') !== null`)
      expect(await page.evaluate(`document.body.innerText`)).toContain('requires selecting a repository')
    } finally { await page.close() }
  }, 90_000)

  test("usage exposes quick ranges and a visible refresh label", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage`)
      await until(page, `document.body.innerText.includes('Usage')`)
      await until(page, `document.querySelector('details.usage-controls > summary') !== null`)
      await page.evaluate(`document.querySelector('details.usage-controls > summary').click()`)
      await until(page, `document.querySelector('.usage-refresh')?.getClientRects().length > 0`)
      const text = await page.evaluate(`document.body.innerText`)
      expect(text).toContain('7 days')
      expect(text).toContain('30 days')
      expect(text).toContain('Refresh')
      const controls = await page.evaluate(`(() => { const buttons = [...document.querySelectorAll('[aria-label="Usage range"] button'), document.querySelector('.usage-refresh')], page = document.querySelector('.usage-page').getBoundingClientRect(); return { fits: buttons.every(e => e.getBoundingClientRect().right <= page.right), nowrap: buttons.every(e => getComputedStyle(e).whiteSpace === 'nowrap') } })()`)
      expect(controls).toEqual({ fits: true, nowrap: true })
      for (const range of ['Today', '7 days', '30 days']) {
        await page.evaluate(`[...document.querySelectorAll('[aria-label="Usage range"] button')].find(button => button.textContent === ${JSON.stringify(range)}).click()`)
        expect(await page.evaluate(`[...document.querySelectorAll('[aria-label="Usage range"] button[aria-pressed="true"]')].map(button => button.textContent)`)).toEqual([range])
      }
    } finally { await page.close() }
  }, 90_000)
  test("permission conflicts remain visible on the request card", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&permissionConflict=hold`)
      await until(page, `document.querySelector('.request--permission .request__actions button') !== null`)
      await page.evaluate(`[...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Allow once').click()`)
      await until(page, `typeof window.releasePermissionConflict === 'function' && document.querySelector('.request--permission .request__note[role=status]')?.textContent.includes('Sending human decision')`)
      expect(await page.evaluate(`[...document.querySelectorAll('.request--permission .request__actions button')].every(button => button.disabled)`)).toBe(true)
      await page.evaluate(`window.releasePermissionConflict()`)
      await until(page, `document.querySelector('.request--permission .request__note[role=status]')?.textContent.includes('already settled from another browser')`)
      expect(await page.evaluate(`document.querySelector('.request--permission') !== null`)).toBe(true)
      await page.evaluate(`[...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Deny').click()`)
      await until(page, `document.querySelector('.request--permission .request__note[role=status]')?.textContent.includes('Sending human decision')`)
      expect(await page.evaluate(`[...document.querySelectorAll('.request--permission .request__actions button')].every(button => button.disabled)`)).toBe(true)
      await page.evaluate(`window.releasePermissionConflict()`)
      await until(page, `document.querySelector('.request--permission .request__note[role=status]')?.textContent.includes('already settled from another browser')`)
    } finally { await page.close() }
  }, 90_000)

  test("Settings explains browser closing and machine-managed capabilities", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const width of [390, 1440]) {
        await page.setViewport(width, 900)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings#settings/system`)
        await openSettingsMore(page, "More")
        await until(page, `document.querySelector('[aria-labelledby="system-application-heading"]') !== null && document.querySelector('.top-bar__end .remote-connection-label')?.textContent?.trim() === 'Connected'`)
        const bar = await page.evaluate(`(() => {
          const end = document.querySelector('.top-bar__end')
          const conn = end?.querySelector('.remote-connection')
          const note = end?.querySelector('.top-bar__settings-note')
          const close = end?.querySelector('.top-bar__settings-close')
          if (!conn || !note || !close) return { mounted: false, connVisible: false, noteVisible: false, closeVisible: false, label: '', ariaLabel: '', noteText: '', closeLabel: '', domOrder: false, sameRow: false, horizontalOrder: false }
          const visible = (el) => { const s = getComputedStyle(el), r = el.getBoundingClientRect(); return s.display !== 'none' && s.visibility !== 'hidden' && r.width > 0 && r.height > 0 }
          const c = conn.getBoundingClientRect(), n = note.getBoundingClientRect(), x = close.getBoundingClientRect()
          const noteShown = visible(note)
          const activeRects = noteShown ? [c, n, x] : [c, x]
          return {
            mounted: true,
            connVisible: visible(conn),
            noteVisible: noteShown,
            closeVisible: visible(close),
            label: conn.querySelector('.remote-connection-label')?.textContent?.trim() ?? '',
            ariaLabel: conn.getAttribute('aria-label') ?? '',
            noteText: note.textContent?.trim() ?? '',
            closeLabel: close.getAttribute('aria-label') ?? '',
            domOrder: Boolean(conn.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING) && Boolean(note.compareDocumentPosition(close) & Node.DOCUMENT_POSITION_FOLLOWING),
            sameRow: Math.max(...activeRects.map((r) => r.top)) < Math.min(...activeRects.map((r) => r.bottom)),
            horizontalOrder: noteShown ? c.right <= n.left + 1 && n.right <= x.left + 1 : c.right <= x.left + 1,
          }
        })()`, (value: unknown) => {
          const record = decodeRecord(value)
          return {
            mounted: decodeBoolean(record["mounted"]),
            connVisible: decodeBoolean(record["connVisible"]),
            noteVisible: decodeBoolean(record["noteVisible"]),
            closeVisible: decodeBoolean(record["closeVisible"]),
            label: decodeString(record["label"]),
            ariaLabel: decodeString(record["ariaLabel"]),
            noteText: decodeString(record["noteText"]),
            closeLabel: decodeString(record["closeLabel"]),
            domOrder: decodeBoolean(record["domOrder"]),
            sameRow: decodeBoolean(record["sameRow"]),
            horizontalOrder: decodeBoolean(record["horizontalOrder"]),
          }
        })
        expect(bar).toEqual({
          mounted: true,
          connVisible: true,
          noteVisible: width >= 501,
          closeVisible: true,
          label: "Connected",
          ariaLabel: "Connected",
          noteText: "Studio Mac",
          closeLabel: "Close settings",
          domOrder: true,
          sameRow: true,
          horizontalOrder: true,
        })
        expect(await page.evaluate(`document.querySelector('[aria-labelledby="system-application-heading"]').innerText.split('App mode').length - 1`)).toBe(1)
        const text = await page.evaluate(`[...document.querySelectorAll('.route-panel--active details.preferences__more[open], .route-panel:not([inert]) details.preferences__more[open]')].find(node => node.querySelector('summary')?.textContent?.trim() === 'More').innerText`)
        expect(text).toContain("Closing this browser disconnects only this tab")
        expect(text).toContain("Saved permissions, MCP servers, plugins")
        expect(text).toContain("interactive terminals or Git working trees")
        expect(await page.evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth`)).toBe(true)
      }
    } finally { await page.close() }
  }, 90_000)

  test("Sessions sheet rows carry no pin while the Sessions table pins and unpins without opening a Session", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_running"]') !== null`)
      expect(await page.evaluate(`document.querySelectorAll('.overlay--sessions-sheet .session-pin__button').length`)).toBe(0)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&acceptedPreview=1`)
      await until(page, `document.querySelector('.sessions-table button[aria-label="Manage Verify provider auth fallback"]') !== null`)
      expect(await page.evaluate(`document.querySelectorAll('.sessions-table .session-pin__button').length`)).toBe(0)
      await page.evaluate(`document.querySelector('.sessions-table button[aria-label="Manage Verify provider auth fallback"]').click()`)
      await until(page, `!!([...document.querySelectorAll('dialog[open] button')].find(button => button.textContent.trim() === 'Pin' && !button.disabled))`)
      await page.evaluate(`[...document.querySelectorAll('dialog[open] button')].find(button => button.textContent.trim() === 'Pin' && !button.disabled).click()`)
      await until(page, `!!([...document.querySelectorAll('dialog[open] button')].find(button => button.textContent.trim() === 'Unpin' && !button.disabled))`)
      expect(await page.evaluate(`location.pathname`)).toBe("/remote/sessions")
      await page.evaluate(`[...document.querySelectorAll('dialog[open] button')].find(button => button.textContent.trim() === 'Unpin' && !button.disabled).click()`)
      await until(page, `!!([...document.querySelectorAll('dialog[open] button')].find(button => button.textContent.trim() === 'Pin' && !button.disabled))`)
      expect(await page.evaluate(`window.requestLog.filter(item => item.operation === 'session.pin' || item.operation === 'session.unpin').map(item => item.operation)`)).toEqual(["session.pin", "session.unpin"])
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('.top-bar__switcher') !== null`)
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_running"]') !== null`)
      expect(await page.evaluate(`document.querySelectorAll('.overlay--sessions-sheet .session-pin__button').length`)).toBe(0)
    } finally { await page.close() }
  }, 90_000)

  test("Sessions page pin controls report failures without changing state", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&acceptedPreview=1&pinFailure=1`)
      await until(page, `document.querySelector('.sessions-table__row button[aria-label="Manage Verify provider auth fallback"]') !== null`)
      await page.evaluate(`document.querySelector('.sessions-table__row button[aria-label="Manage Verify provider auth fallback"]').click()`)
      await until(page, `[...document.querySelectorAll('dialog[open] button')].some(button => button.textContent.trim() === 'Pin')`)
      await page.evaluate(`[...document.querySelectorAll('dialog[open] button')].find(button => button.textContent.trim() === 'Pin').click()`)
      await until(page, `document.querySelector('dialog[open]')?.textContent.includes('Pinning denied')`)
      expect(await page.evaluate(`[...document.querySelectorAll('dialog[open] button')].some(button => button.textContent.trim() === 'Pin')`)).toBe(true)
      expect(await page.evaluate(`window.requestLog.filter(item => item.operation === 'session.pin' || item.operation === 'session.unpin').map(item => item.operation)`)).toEqual(["session.pin"])
    } finally { await page.close() }
  }, 90_000)
  test("workspace destinations have distinct routes, current-page state and working history", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two`)
      await until(page, `document.querySelector('.top-bar__switcher') !== null`)
      const titleIs = (label: string) => `document.querySelector('.top-bar__title')?.textContent.trim() === ${JSON.stringify(label)}`
      for (const [label, path] of [["Projects", "/remote/projects"], ["Sessions", "/remote/sessions"], ["Workspaces", "/remote/workspaces"], ["Usage", "/remote/usage"], ["Settings", "/remote/settings"]] as const) {
        const previous = await page.evaluate(`location.pathname`, decodeString)
        await openSheet(page)
        await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[data-destination="${label.toLowerCase()}"]').click()`)
        await until(page, `location.pathname === ${JSON.stringify(path)} && document.querySelector('.overlay--sessions-sheet') === null && ${titleIs(label)}`)
        await openSheet(page)
        expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations [aria-current="page"]')].map(link => link.dataset.destination)`, decodeArray(decodeString))).toEqual([label.toLowerCase()])
        await page.pressEscape()
        await until(page, `document.querySelector('.overlay--sessions-sheet') === null`)
        if (label === "Workspaces") {
          await until(page, `document.querySelector('.workspaces-page')?.innerText.includes('Other repository')`)
          expect(await page.evaluate(`document.querySelectorAll('.workspace__rail').length === 0 && document.querySelectorAll('.workspaces-page h1').length === 1`)).toBe(true)
        }
        await page.evaluate(`history.back()`)
        await until(page, `location.pathname === ${JSON.stringify(previous)}`)
        await page.evaluate(`history.forward()`)
        await until(page, `location.pathname === ${JSON.stringify(path)} && ${titleIs(label)}`)
      }
      await page.evaluate(`history.back()`)
      await until(page, `location.pathname === '/remote/usage' && ${titleIs("Usage")}`)
      await page.evaluate(`history.forward()`)
      await until(page, `location.pathname === '/remote/settings' && ${titleIs("Settings")}`)
    } finally { await page.close() }
  }, 90_000)
  test("workspace directory shows actual repositories and reports empty and failed reads on phone", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      for (const [query, text] of [["", "Other repository"], ["&workspaces=many", "llama-cpp-proxy-with-a-long-repository-name"], ["&workspaces=empty", "No previously opened workspaces"], ["&workspaces=error", "Workspace inventory unavailable"]] as const) {
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=workspaces${query}`)
        await until(page, `document.querySelector('.workspaces-page')?.innerText.includes(${JSON.stringify(text)})`)
        expect(await page.evaluate(`(() => { const page=document.querySelector('.workspaces-page'); return page.getBoundingClientRect().width > 0 && document.documentElement.scrollWidth <= innerWidth })()`)).toBe(true)
      }
    } finally { await page.close() }
  }, 90_000)
  test("desktop companion docks right in the workbench below the header without reflow (W173)", async () => {
    for (const width of [768, 1279, 1280, 1440]) {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(width, 900)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two`)
        await until(page, `document.querySelector('[aria-label="Open Team"]:not([disabled])') !== null`)
        await until(page, `document.querySelector('.composer__input') !== null`)
        if (width >= 780) {
          await until(page, `document.querySelector('[aria-label="Close Session companion"]') !== null`)
          await page.evaluate(`document.querySelector('[aria-label="Close Session companion"]').click()`)
          await until(page, `document.querySelector('.team-control__panel') === null`)
        }
        await page.evaluate(`window.companionGeometry = () => ['.app__head', '.workspace__scroll', '.composer'].map(selector => document.querySelector(selector).getBoundingClientRect().toJSON()); window.beforeCompanion = window.companionGeometry(); document.querySelector('[aria-label="Open Team"]').click()`)
        await until(page, `document.querySelector('.team-control__panel:not(.team-control--entering)') !== null && document.querySelector('.team-control__panel').getAnimations().length === 0`)
        const geometry = `(() => { const panel = document.querySelector('.team-control__panel'), box = panel.getBoundingClientRect(), [header, scroll] = window.companionGeometry(), before = window.beforeCompanion; return { stable: JSON.stringify(window.companionGeometry()) === JSON.stringify(before), headerStable: Math.abs(header.top - before[0].top) <= 0.5 && Math.abs(header.height - before[0].height) <= 0.5, reserved: getComputedStyle(panel).position === 'relative' && scroll.right <= box.left + 0.5, top: Math.abs(box.top - header.bottom) <= 0.5, right: panel.dataset.mode === 'docked' && panel.dataset.edge === 'right' && Math.abs(box.right - document.querySelector('.workspace__main').getBoundingClientRect().right) <= 0.5, overlap: box.left < scroll.right && box.top < scroll.bottom && panel.contains(document.elementFromPoint(box.left + 8, box.top + 8)), width: Math.round(box.width), noOverflow: document.documentElement.scrollWidth <= innerWidth }; })()`
        const expected = width < 780
          ? { stable: true, headerStable: true, reserved: false, top: true, right: true, overlap: true, width: Math.min(394, width), noOverflow: true }
          : { stable: false, headerStable: true, reserved: true, top: true, right: true, overlap: false, width: Math.min(358, Math.floor(width * 0.45)), noOverflow: true }
        expect(await page.evaluate(geometry)).toEqual(expected)
        await page.evaluate(`document.querySelector('.companion__tabs [aria-controls="companion-context"]').click()`)
        expect(await page.evaluate(geometry)).toEqual(expected)
      } finally { await page.close() }
    }
  }, 90_000)
  test("Team shows the current Session context, autonomy and active goal", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1`)
      await until(page, `document.querySelector('[aria-label="Open Team"]:not([disabled])') !== null`)
      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      await until(page, `document.querySelector('.companion__header') !== null`)
      await page.evaluate(`document.querySelector('.companion__tabs [aria-controls="companion-context"]').click()`)
      const summary = await page.evaluate(`document.querySelector('#companion-context').innerText`)
      expect(summary).toContain("104,000 remaining · 19% used")
      expect(summary).toContain("Open Usage · cumulative spend")
      expect(summary).toContain("Compact context")
      expect(summary).toContain("Loaded transcript messages")
      expect(await page.evaluate(`document.querySelectorAll('#companion-context .companion__context-actions').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('.companion__header button[aria-label^="Approval:"]').getAttribute('aria-label')`)).toMatch(/^Approval: /)
      expect(await page.evaluate(`document.querySelector('.companion__header').innerText`)).toContain("Goal · Active")
      expect(await page.evaluate(`document.querySelector('.team-view__session-summary') === null`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.workspace__main').getBoundingClientRect().right > document.querySelector('.team-control__panel').getBoundingClientRect().left`)).toBe(true)
      await page.evaluate(`document.querySelector('.companion__header button[aria-label^="Approval:"]').click()`)
      await until(page, `window.remoteMutationReport().some(item => item.operation === 'session.autonomy.set')`)
    } finally { await page.close() }
  }, 90_000)
  for (const [width, height] of [[1440, 900], [390, 844]] as const) for (const theme of ["light", "dark"] as const) {
    test(`session navigation shows priority counts and filters at ${width} in ${theme}`, async () => {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&theme=${theme}`)
        await until(page, `document.querySelector('.composer-resident textarea') !== null`)
        await openSheet(page)
        const panel = ".overlay--sessions-sheet"
        await until(page, `document.querySelector('${panel} .session-filters button')?.getAttribute('aria-label') === 'All 3'`)
        await until(page, `document.querySelector('${panel} .session-row__state')?.textContent === 'Waiting'`)
        expect(await page.evaluate(`document.querySelectorAll('${panel} .session-pin__button, ${panel} .session-row__meta, ${panel} .session-panel__summary').length`)).toBe(0)
        expect(await page.evaluate(`[...document.querySelectorAll('${panel} .session-filters button')].map(button => button.getAttribute('aria-label'))`)).toEqual(["All 3", "Waiting 1", "Running 1", "Idle 1"])
        expect(await page.evaluate(`new Set([...document.querySelectorAll('${panel} .session-filters button')].map(button => Math.round(button.getBoundingClientRect().top))).size`)).toBe(1)
        expect(await page.evaluate(`(() => { const strip = document.querySelector('${panel} .session-filters'), box = strip.getBoundingClientRect(); return [...strip.children].every((button) => button.getBoundingClientRect().right <= box.right + 0.5) })()`)).toBe(true)
        expect(await page.evaluate(`document.querySelector('${panel} .session-list__group').textContent.trim()`)).toContain("/workspace/ycoding")
        expect(await page.evaluate(`document.querySelector('${panel} .session-list').textContent`)).toContain("Waiting for approval")
        await page.evaluate(`document.querySelector('${panel} .session-filters button:nth-child(2)').click()`)
        await until(page, `document.querySelector('${panel} .session-filters button:nth-child(2)')?.getAttribute('aria-pressed') === 'true'`)
        await page.evaluate(`document.querySelector('${panel} .session-filters button:first-child').click()`)
        await until(page, `document.querySelector('${panel} .session-filters button:first-child')?.getAttribute('aria-pressed') === 'true'`)
        await page.pressEscape()
        await until(page, `document.querySelector('.overlay--sessions-sheet') === null`)
        await until(page, `document.querySelector('.file-change-card__summary') !== null`)
        await page.evaluate(`document.querySelector('.file-change-card__summary').click()`)
        await until(page, `document.querySelector('.file-change-card__file-toggle') !== null`)
        await page.evaluate(`document.querySelector('.file-change-card__file-toggle').click()`)
        await until(page, `document.querySelector('.file-change-card__diff .file-change-card__code') !== null && document.querySelector('.composer__context') !== null`)
        expect(await page.evaluate(`document.querySelector('${width < 768 ? ".composer__mobile-trigger" : ".composer__context-trigger"}').getAttribute('aria-label')`)).toContain("19% used · 81% left")
        expect(await page.evaluate(`document.querySelector('.file-change-card__diff').innerText`)).toContain("export { next }")
        if (width >= 768) {
          await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
          await until(page, `document.querySelector('.companion__tabs [aria-controls="companion-context"]') !== null`)
          await page.evaluate(`document.querySelector('.companion__tabs [aria-controls="companion-context"]').click()`)
          await until(page, `document.querySelector('#companion-context')?.innerText.includes('19% used')`)
          await until(page, `document.querySelector('.team-control__panel:not(.team-control--entering)') !== null`)
          await page.evaluate(`Promise.all(document.querySelector('.team-control__panel').getAnimations().map(animation => animation.finished.catch(() => undefined)))`)
        }
        await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
        if (width < 768) {
          await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.scrollTop = root.scrollHeight })()`)
          expect(await page.evaluate(`(() => { const deny = [...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Deny').getBoundingClientRect(), nav = document.querySelector('.transcript-navigation__controls').getBoundingClientRect(); return deny.bottom <= nav.top || deny.right <= nav.left })()`)).toBe(true)
        }
        const directory = process.env.YCODING_WEB_CAPTURE_DIR
        if (directory) await Bun.write(join(directory, `accepted-ui-unobscured-${width}-${theme}-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
        if (width < 768) {
          await page.wheel(width / 2, height / 3, 0, -500)
          await until(page, `document.querySelector('.file-change-card__summary').getBoundingClientRect().top >= document.querySelector('.top-bar').getBoundingClientRect().bottom`)
          await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'), card = document.querySelector('.file-change-card'); root.scrollTop += card.getBoundingClientRect().top - root.getBoundingClientRect().top - 12 })()`)
          await until(page, `(()=>{const action=[...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Deny').getBoundingClientRect(),nav=document.querySelector('.transcript-navigation__controls').getBoundingClientRect(),scroll=document.querySelector('.workspace__scroll').getBoundingClientRect(),reserve=parseFloat(getComputedStyle(document.querySelector('.workspace__main')).getPropertyValue('--yc-composer-reserve'))||0;return action.top>=scroll.bottom-reserve||action.bottom<=nav.top||action.top>=nav.bottom||action.right<=nav.left||action.left>=nav.right})()`)
          expect(await page.evaluate(`(()=>{const action=[...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Deny').getBoundingClientRect(),nav=document.querySelector('.transcript-navigation__controls').getBoundingClientRect();return action.bottom<=nav.top||action.top>=nav.bottom||action.right<=nav.left||action.left>=nav.right})()`)).toBe(true)
          await page.evaluate(`[...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Deny').focus()`)
          await until(page, `(()=>{const action=[...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Deny').getBoundingClientRect(),nav=document.querySelector('.transcript-navigation__controls').getBoundingClientRect();return action.bottom<=nav.top||action.top>=nav.bottom||action.right<=nav.left||action.left>=nav.right})()`)
          expect(await page.evaluate(`(() => { const deny = [...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Deny'), before = deny.getBoundingClientRect(), scroll = document.querySelector('.workspace__scroll').getBoundingClientRect(), controls = document.querySelector('.transcript-navigation__controls'), navBefore = controls.getBoundingClientRect(); const reserve = parseFloat(getComputedStyle(document.querySelector('.workspace__main')).getPropertyValue('--yc-composer-reserve')) || 0, visibleBottom = scroll.bottom - reserve; const visibleClear = before.top >= visibleBottom || before.bottom <= navBefore.top || before.top >= navBefore.bottom || before.right <= navBefore.left || before.left >= navBefore.right; deny.focus(); const rect = deny.getBoundingClientRect(), nav = controls.getBoundingClientRect(); const hit = [[0.1, 0.5], [0.5, 0.5], [0.9, 0.5]].every(([x, y]) => document.elementFromPoint(rect.left + rect.width * x, rect.top + rect.height * y) === deny); return { visibleClear, clear: rect.bottom <= nav.top || rect.top >= nav.bottom || rect.right <= nav.left || rect.left >= nav.right, hit, focus: document.activeElement === deny, deny: rect.toJSON(), nav: nav.toJSON() } })()`)).toMatchObject({ visibleClear: true, clear: true, hit: true, focus: true })
          if (directory) await Bun.write(join(directory, `accepted-ui-scrolled-${width}-${theme}-${crypto.randomUUID()}.png`), Buffer.from(await page.screenshot(), "base64"))
        }
      } finally { await page.close() }
    }, 90_000)
  }
  test("keeps the machine state unknown while the account read is pending", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?account=pending&noSelection=1`)
      await until(page, `document.querySelector('.remote-connection')?.getAttribute('aria-label')?.includes('Checking account')`)
      expect(await page.evaluate(`document.querySelector('.status-strip') === null`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.workspace__rail-footer').length`)).toBe(0)
    } finally { await page.close() }
  })

  test("names generic and repository-scoped creation New chat", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions`)
      await until(page, `document.querySelector('.sessions-page__content .new-session__trigger') !== null`)
      expect(await page.evaluate(`document.querySelector('.sessions-page > .page-head .new-session__trigger').getAttribute('aria-label')`)).toBe("New chat")
      expect(await page.evaluate(`document.querySelector('.sessions-page__content .new-session__trigger').getAttribute('aria-label')`)).toBe("New chat in ycoding")
      expect(await page.evaluate(`document.querySelector('.sessions-page__content .new-session__trigger').dataset.tooltip`)).toBe("New chat in ycoding")
      await page.evaluate(`document.querySelector('.sessions-page > .page-head .new-session__trigger').click()`)
      await until(page, `document.querySelector('.new-session-composer') !== null`)
      expect(await page.evaluate(`document.querySelector('.new-session-composer').getAttribute('aria-label')`)).toBe("New chat")
      await page.setViewport(844, 390)
      await page.setCoarsePointer(true)
      await openSheet(page)
      await until(page, `document.querySelector('.overlay--sessions-sheet .new-session__trigger') !== null`)
      expect(await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').getAttribute('aria-label')`)).toBe("New chat")
      expect(await page.evaluate(`(() => { const box = document.querySelector('.overlay--sessions-sheet .new-session__trigger').getBoundingClientRect(); return box.width >= 44 && box.height >= 44 })()`)).toBe(true)
    } finally { await page.close() }
  })

  for (const [width, height] of [[1440, 900], [390, 400], [320, 568]]) {
    test(`keeps the Session title and switcher pinned while reading the latest output at ${width}`, async () => {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
        await until(page, `document.querySelector('.composer-resident textarea') !== null`)
        await page.evaluate(`document.querySelector('.fixture__banner')?.remove();document.querySelector('.fixture__controls')?.remove();document.querySelector('.workspace__scroll').scrollTop=1000000`)
        const layout = await page.evaluate(`(() => {
          const header=document.querySelector('.top-bar'), switcher=document.querySelector('.top-bar__switcher'), title=document.querySelector('.top-bar__title'), scroll=document.querySelector('.workspace__scroll'), field=document.querySelector('.composer-resident textarea');
          const h=header.getBoundingClientRect(),s=switcher.getBoundingClientRect(),t=title.getBoundingClientRect(),f=field.getBoundingClientRect();return {pinned:header.contains(switcher)&&header.contains(title)&&h.top>=0&&h.bottom<=innerHeight,visible:t.top>=0&&t.bottom<=innerHeight&&t.width>0&&s.height>=32,reading:scroll.clientHeight,composerVisible:f.top>=0&&f.bottom<=innerHeight}
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, pinned: (decodeBoolean)(record["pinned"]), visible: (decodeBoolean)(record["visible"]), reading: (decodeNumber)(record["reading"]), composerVisible: (decodeBoolean)(record["composerVisible"]) } })
        expect(layout.pinned).toBe(true)
        expect(layout.visible).toBe(true)
        expect(layout.reading).toBeGreaterThanOrEqual(48)
        expect(layout.composerVisible).toBe(true)
      } finally { await page.close() }
    }, 90_000)
  }

  test("owns the approved navigation across inventory, detail, creation and preferences", async () => {
    const page = await requireBrowser().openPage()
    try {
      for (const width of [390, 768, 1440]) {
        await page.setViewport(width, 900)
        await page.setCoarsePointer(width < 768)
        for (const view of ["chat", "sessions", "usage", "settings"]) {
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=${view}&theme=light`)
          await until(page, `document.querySelector('.remote-connection-label')?.textContent.includes('Connected') && document.querySelector('.top-bar__switcher') !== null`)
          expect(await page.evaluate(`document.querySelectorAll('.workspace__rail, .activity-bar, .bottom-nav').length`)).toBe(0)
          await openSheet(page)
          const state = await page.evaluate(`(() => {
            const links = [...document.querySelectorAll('.overlay--sessions-sheet .destinations a:not([data-destination="chat"])')]
            const minHeight = innerWidth < 768 ? 44 : 32
            return {
              links: links.map(link => new URL(link.href).pathname).sort(),
              current: document.querySelector('.overlay--sessions-sheet .destinations [aria-current="page"]')?.dataset.destination ?? '',
              overflow: document.documentElement.scrollWidth > innerWidth,
              undersized: links.filter(link => { const box=link.getBoundingClientRect();return box.width < 44 || box.height < minHeight }).length,
            }
          })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, links: (decodeArray(decodeString))(record["links"]), current: (decodeString)(record["current"]), overflow: (decodeBoolean)(record["overflow"]), undersized: (decodeNumber)(record["undersized"]) } })
          expect(state.links).toEqual(["/remote/projects", "/remote/sessions", "/remote/settings", "/remote/usage", "/remote/workspaces"])
          expect(state.current).toBe(view === "chat" ? "chat" : view)
          expect(state.overflow).toBe(false)
          expect(state.undersized).toBe(0)
        }
      }
    } finally { await page.close() }
  }, 120_000)

  test("creates only from the composer and resumes the identified Session without losing its draft", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.close()
      for (const width of [390, 1440]) {
        const page = await requireBrowser().openPage()
        try {
          await page.setViewport(width, 900)
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&theme=dark`)
          await until(page, `document.querySelector('.composer-resident textarea') !== null`)
          await page.evaluate(`(() => { const field=document.querySelector('.composer-resident textarea');field.value='Keep this Session draft';field.dispatchEvent(new InputEvent('input',{bubbles:true})); })()`)
          await openSheet(page)
          await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[data-destination="settings"]').click()`)
          await until(page, `document.querySelector('.app--settings') !== null && document.querySelector('.overlay--sessions-sheet') === null`)
          await openSheet(page)
          await until(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_fixture"]') !== null`)
          await page.evaluate(`document.querySelector('.overlay--sessions-sheet [data-session-id="ses_fixture"]').click()`)
          await until(page, `document.querySelector('.app--selected') !== null && new URLSearchParams(location.search).get('session_id') === 'ses_fixture'`)
          expect(await page.evaluate(`document.querySelector('.composer-resident textarea').value`)).toBe("Keep this Session draft")
          await openSheet(page)
          await until(page, `document.querySelector('.overlay--sessions-sheet .new-session__trigger:not([disabled])') !== null`)
          await page.evaluate(`document.querySelector('.overlay--sessions-sheet .new-session__trigger').click()`)
          await until(page, `document.querySelector('.new-session-composer') !== null && !document.querySelector('.new-session-composer').closest('[inert]')`)
          expect(await page.evaluate(`location.pathname`)).toBe("/remote")
          expect(await page.evaluate(`window.remoteMutationReport().filter(item => item.operation === 'session.create' || item.operation === 'session.prompt').length`)).toBe(0)
        } finally { await page.close() }
      }
    } finally { await page.close().catch(() => undefined) }
  }, 90_000)

  test("keeps navigation and workspace selection reachable on non-conversation routes without a rail", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&workspaces=many&theme=dark`)
      await until(page, `document.querySelectorAll('.sessions-table__name').length > 0`)
      expect(await page.evaluate(`document.querySelectorAll('.workspace__rail, .activity-bar, .app-header button[aria-label="Hide session list"]').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('.sessions-page__workspace-select').getBoundingClientRect().height > 0`)).toBe(true)
      await openSheet(page)
      expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations a:not([data-destination="chat"])')].length`)).toBe(5)
      expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations a:not([data-destination="chat"])')].every(link => { const box=link.getBoundingClientRect();return box.width>=44&&box.height>=32 })`)).toBe(true)
      await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[href="/remote/settings"]').click()`)
      await until(page, `document.querySelector('.app--settings') !== null`)
      await openSheet(page)
      await page.pressEscape()
      await until(page, `document.querySelector('.overlay--sessions-sheet') === null && document.activeElement?.classList.contains('top-bar__switcher')`)
    } finally { await page.close() }
  }, 90_000)
})

function requireBrowser() {
  if (!browser) throw new Error("Browser unavailable")
  return browser
}

async function openSettingsMore(page: Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>, summary: string): Promise<void> {
  const details = `[...document.querySelectorAll('.route-panel--active details.preferences__more, .route-panel:not([inert]) details.preferences__more')].find(node => node.querySelector('summary')?.textContent?.trim() === ${JSON.stringify(summary)})`
  for (let attempt = 0; attempt < 600 && !await page.evaluate(`${details} !== undefined`, Boolean); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`(() => { const node = ${details}; if (node && !node.open) node.querySelector('summary').click() })()`)
  for (let attempt = 0; attempt < 600 && !await page.evaluate(`(${details}?.open === true && ${details}.children.length > 1)`, Boolean); attempt += 1) await Bun.sleep(50)
}

async function until(page: Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>, expression: string) {
  await page.evaluate(`new Promise((resolve,reject) => { const deadline=performance.now()+30000;const check=()=>{ if(${expression}) {resolve(true);return;} if(performance.now()>deadline) {reject(new Error('Workspace condition did not settle: ' + ${JSON.stringify(JSON.stringify(expression))}));return;} requestAnimationFrame(check); };check(); })`)
}

async function ready() {
  return fetch(`http://127.0.0.1:${port}/verify/remote.html`).then(response => response.ok, () => false)
}

async function openSheet(page: Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>) {
  await until(page, `document.querySelector('.top-bar__switcher') !== null`)
  await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  await until(page, `document.querySelector('.overlay--sessions-sheet') !== null`)
}
