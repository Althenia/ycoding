import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4384
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

beforeAll(async () => {
  if (!await ready()) server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 80 && !await ready(); attempt += 1) await Bun.sleep(100)
  if (!await ready()) throw new Error("Vite did not start the workspace fixture")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

const chat = (theme: string, extra = "") => `http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&theme=${theme}${extra}`

for (const theme of ["light", "dark"] as const) {
  describe(`request cards in ${theme}`, () => {
    test("space option rows evenly, mark selection with the cobalt inset bar only and align the free-text field", async () => {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(1440, 1400)
        await page.setColorScheme(theme)
        await page.navigate(chat(theme, "&requests=form"))
        await until(page, `document.querySelector('#pending-requests .question__custom input') !== null`)
        await page.evaluate(`document.querySelector('#pending-requests .question__option input').click()`)
        await page.evaluate(`new Promise((resolve) => requestAnimationFrame(resolve)).then(() => Promise.all([...document.querySelectorAll('#pending-requests .question__option')].flatMap((option) => option.getAnimations()).map((animation) => animation.finished.catch(() => undefined))))`)
        const card = await page.evaluate(`(() => {
          const card = document.querySelector('#pending-requests .question__custom input').closest('.request')
          const options = [...card.querySelectorAll('.question__option')]
          const box = (element) => element.getBoundingClientRect()
          const input = card.querySelector('.question__custom input')
          const question = card.querySelector('.question')
          return {
            header: card.querySelector('.request__header')?.textContent?.trim() ?? '',
            gaps: options.slice(1).map((option, index) => Math.round(box(option).top - box(options[index]).bottom)),
            clipPaths: options.map((option) => getComputedStyle(option.querySelector('input')).clipPath),
            fills: options.map((option) => getComputedStyle(option).backgroundColor),
            bars: options.map((option) => getComputedStyle(option).boxShadow),
            accent: (() => { const probe = document.createElement('i'); probe.style.color = 'var(--yc-accent-graphic)'; card.append(probe); const value = getComputedStyle(probe).color; probe.remove(); return value })(),
            inputHeight: box(input).height,
            controlHeight: parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--yc-control-h')),
            headerToLegend: box(question.querySelector('legend')).top - box(card.querySelector('.request__header')).bottom,
            legendToDescription: box(question.querySelector(':scope > p')).top - box(question.querySelector('legend')).bottom,
            fieldToActions: Math.round(box(card.querySelector('.request__actions .button')).top - box(input).bottom),
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, header: (decodeString)(record["header"]), gaps: (decodeArray(decodeNumber))(record["gaps"]), clipPaths: (decodeArray(decodeString))(record["clipPaths"]), fills: (decodeArray(decodeString))(record["fills"]), bars: (decodeArray(decodeString))(record["bars"]), accent: (decodeString)(record["accent"]), inputHeight: (decodeNumber)(record["inputHeight"]), controlHeight: (decodeNumber)(record["controlHeight"]), headerToLegend: (decodeNumber)(record["headerToLegend"]), legendToDescription: (decodeNumber)(record["legendToDescription"]), fieldToActions: (decodeNumber)(record["fieldToActions"]) } })
        expect(card.header).toBe("Question · choose one")
        expect(new Set(card.gaps).size).toBe(1)
        expect(card.clipPaths.every((value) => value === "inset(50%)")).toBe(true)
        expect(card.fills).toEqual(["rgba(0, 0, 0, 0)", "rgba(0, 0, 0, 0)"])
        expect(card.bars[0]).toBe(`${card.accent} 2px 0px 0px 0px inset`)
        expect(card.bars[1]).toBe("none")
        expect(card.inputHeight).toBe(card.controlHeight)
        expect(card.headerToLegend).toBeGreaterThanOrEqual(8)
        expect(card.legendToDescription).toBeLessThanOrEqual(4)
        expect(card.fieldToActions).toBeGreaterThanOrEqual(8)
      } finally { await page.close() }
    }, 30_000)

    test("keeps a resolved request card in a closing disclosure before it unmounts", async () => {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(1440, 1000)
        await page.setColorScheme(theme)
        await page.navigate(chat(theme))
        await until(page, `document.querySelector('#pending-requests .request--permission .request__actions button') !== null`)
        expect(await page.evaluate(`document.querySelector('#pending-requests .request--permission').closest('.collapsible')?.hasAttribute('data-open') === true`)).toBe(true)
        await page.evaluate(`window.__closing = false; new MutationObserver(() => { const host = [...document.querySelectorAll('#pending-requests .presence-item > .collapsible')].find((item) => !item.hasAttribute('data-open')); if (host) window.__closing = true }).observe(document.body, { subtree: true, attributes: true, childList: true }); [...document.querySelectorAll('#pending-requests .request--permission .request__actions button')].find((button) => button.textContent.trim() === 'Allow once').click()`)
        await until(page, `document.querySelector('#pending-requests .request--permission') === null`)
        expect(await page.evaluate(`window.__closing`)).toBe(true)
      } finally { await page.close() }
    }, 30_000)
  })

  describe(`Session companion in ${theme}`, () => {
    test("keeps Activity and Running open, touch-sized and keyboard reachable", async () => {
      const page = await requireBrowser().openPage()
      try {
        await page.setMobileViewport(320, 844)
        await page.setReducedMotion(true)
        await page.setColorScheme(theme)
        await page.navigate(chat(theme, "&presentation=conversation&team=two"))
        await until(page, `document.querySelector('[aria-label="Open Team"]') !== null`)
        await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
        await until(page, `document.querySelector('#team-panel-subagents .team-view__task') !== null`)
        expect(await page.evaluate(`(() => {
          const panel = document.querySelector('#session-companion-panel')
          const style = (selector) => getComputedStyle(panel.querySelector(selector))
          const controls = [...panel.querySelectorAll('.companion__header button, .companion__tabs button, .team-view__tabs button')]
          return {
            chrome: (() => { const probe = document.createElement('i'); probe.style.color = 'var(--yc-plane-chrome)'; panel.append(probe); const value = getComputedStyle(probe).color; probe.remove(); return style('.companion__header').backgroundColor === value })(),
            pixel: style('.companion__activity-heading h2').fontFamily.replaceAll('"', '').startsWith('Geist Pixel Square,'),
            plain: style('.companion__activity-heading button').borderTopWidth === '0px' && style('[aria-label="Expand Team"]').backgroundColor === 'rgba(0, 0, 0, 0)',
            open: style('#team-panel-subagents .team-view__list').overflowY === 'visible',
            noHorizontalOverflow: panel.scrollWidth <= panel.clientWidth,
            touchTargets: controls.every(button => button.getBoundingClientRect().width >= 44 && button.getBoundingClientRect().height >= 44),
          }
        })()`)).toEqual({ chrome: true, pixel: true, plain: true, open: true, noHorizontalOverflow: true, touchTargets: true })
        await page.evaluate(`document.querySelector('#companion-tab-activity').focus()`)
        await page.pressKey("ArrowRight", "ArrowRight", 39)
        expect(await page.evaluate(`document.activeElement.id`)).toBe("companion-tab-running")
        expect(await page.evaluate(`(() => {
          const running = document.querySelector('#companion-running:not([hidden])')
          return running !== null && getComputedStyle(running.querySelector('h3')).fontFamily.replaceAll('"', '').startsWith('Geist Pixel Square,') && [...running.querySelectorAll('.team-view__list')].every(list => getComputedStyle(list).overflowY === 'visible')
        })()`)).toBe(true)
      } finally { await page.close() }
    }, 30_000)

    for (const width of [1440, 1280]) {
      test(`aligns the header, context total and breakdown columns at ${width}`, async () => {
        const page = await requireBrowser().openPage()
        try {
          await page.setViewport(width, 1000)
          await page.setColorScheme(theme)
          await page.navigate(chat(theme))
          await until(page, `document.querySelector('.companion-context-trigger') !== null`)
          await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
          await until(page, `document.querySelector('#companion-context:not([hidden]) .companion__context-row') !== null`)
          await page.evaluate(`new Promise((resolve) => setTimeout(resolve, 400))`)
          const layout = await page.evaluate(`(() => {
            const panel = document.querySelector('#session-companion-panel')
            const box = (element) => element.getBoundingClientRect()
            const header = panel.querySelector('.companion__header')
            const pills = [...header.querySelectorAll('.companion__pill')]
            const parts = [panel.querySelector('.reader-panel__bar h2'), panel.querySelector('.reader-panel__bar [aria-label="Close Session companion"]')]
            const baseline = (element) => { const probe = document.createElement('span'); probe.style.cssText = 'display:inline-block;inline-size:0;block-size:0;vertical-align:baseline'; element.append(probe); const value = box(probe).top; probe.remove(); return value }
            const total = panel.querySelector('.companion__context-total'), unit = panel.querySelector('.companion__context-capacity'), eyebrow = panel.querySelector('.companion__context-eyebrow'), label = panel.querySelector('.rl-context-summary'), note = panel.querySelector('.rl-context-note')
            const lineHeight = parseFloat(getComputedStyle(label).lineHeight)
            const actions = [...panel.querySelectorAll('#companion-context .companion__context-footer .rl-context-footer-row')]
            return {
              column: box(panel).width,
              centers: parts.map((part) => box(part).top + box(part).height / 2),
              titleLeft: box(pills[0]).left,
              tabsLeft: box(panel.querySelector('.companion__tabs')).left,
              contentLeft: box(panel.querySelector('#companion-context')).left,
              pillGap: box(pills[1]).left - box(pills[0]).right, policyGap: parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--yc-space-1')),
              totalBaseline: baseline(total), unitBaseline: baseline(unit), totalTop: box(total).top, unitTop: box(unit).top,
              eyebrow: eyebrow.textContent.trim(), label: label.textContent.trim(), capacity: unit.textContent.trim(), noteFont: getComputedStyle(note).fontFamily, labelFont: getComputedStyle(label).fontFamily, noteLines: Math.round(box(label).height / lineHeight),
              countRights: [...panel.querySelectorAll('.companion__context-row .companion__context-count')].map((value) => Math.round(box(value).right)),
              percentRights: [...panel.querySelectorAll('.companion__context-row .companion__context-percent')].map((value) => Math.round(box(value).right)),
              valueFont: getComputedStyle(panel.querySelector('.companion__context-row dd')).fontFamily,
              numeric: getComputedStyle(panel.querySelector('.companion__context-row dd')).fontVariantNumeric,
              actionHeights: actions.map((action) => box(action).height),
              actionRadii: actions.map((action) => getComputedStyle(action).borderRadius),
              actionPadding: actions.map((action) => getComputedStyle(action).paddingInline),
            }
          })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, column: (decodeNumber)(record["column"]), centers: (decodeArray(decodeNumber))(record["centers"]), titleLeft: (decodeNumber)(record["titleLeft"]), tabsLeft: (decodeNumber)(record["tabsLeft"]), contentLeft: (decodeNumber)(record["contentLeft"]), pillGap: (decodeNumber)(record["pillGap"]), policyGap: (decodeNumber)(record["policyGap"]), totalBaseline: (decodeNumber)(record["totalBaseline"]), unitBaseline: (decodeNumber)(record["unitBaseline"]), unitTop: (decodeNumber)(record["unitTop"]), totalTop: (decodeNumber)(record["totalTop"]), eyebrow: (decodeString)(record["eyebrow"]), label: (decodeString)(record["label"]), capacity: (decodeString)(record["capacity"]), noteFont: (decodeString)(record["noteFont"]), labelFont: (decodeString)(record["labelFont"]), noteLines: (decodeNumber)(record["noteLines"]), countRights: (decodeArray(decodeNumber))(record["countRights"]), percentRights: (decodeArray(decodeNumber))(record["percentRights"]), valueFont: (decodeString)(record["valueFont"]), numeric: (decodeString)(record["numeric"]), actionHeights: (decodeArray(decodeNumber))(record["actionHeights"]), actionRadii: (decodeArray(decodeString))(record["actionRadii"]), actionPadding: (decodeArray(decodeString))(record["actionPadding"]) } })
          expect(layout.column).toBeCloseTo(Math.min(358, Math.floor(width * 0.45)), 0)
          expect(Math.max(...layout.centers) - Math.min(...layout.centers)).toBeLessThanOrEqual(1)
          expect(Math.abs(layout.titleLeft - layout.tabsLeft)).toBeLessThanOrEqual(0.5)
          expect(Math.abs(layout.titleLeft - layout.contentLeft)).toBeLessThanOrEqual(0.5)
          expect(layout.pillGap).toBe(layout.policyGap)
          expect(Math.abs(layout.totalBaseline - layout.unitBaseline)).toBeLessThanOrEqual(1)
          expect(layout.eyebrow).toBe("Active window")
          expect(layout.capacity).toBe("/ 128K tokens")
          expect(layout.label).toBe("104,000 remaining · 19% used")
          for (const font of [layout.labelFont, layout.noteFont]) {
            expect(font.replaceAll('"', '')).toStartWith("Geist Pixel Square,")
            expect(font).not.toContain("Mono")
          }
          expect(layout.noteLines).toBe(1)
          expect(layout.countRights.length).toBe(7)
          expect(new Set(layout.countRights).size).toBe(1)
          expect(new Set(layout.percentRights).size).toBe(1)
          expect(layout.valueFont).toContain("JetBrains Mono")
          expect(layout.numeric).toContain("tabular-nums")
          expect(layout.actionHeights.length).toBe(2)
          expect(new Set(layout.actionHeights).size).toBe(1)
          expect(new Set(layout.actionRadii).size).toBe(1)
          expect(new Set(layout.actionPadding).size).toBe(1)
        } finally { await page.close() }
      }, 30_000)
    }

    test("opens and switches tabs with the shared motion tokens", async () => {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(1440, 900)
        await page.setColorScheme(theme)
        await page.navigate(chat(theme))
        await until(page, `document.querySelector('[aria-label="Open Team"]') !== null`)
        await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
        await until(page, `document.querySelector('#session-companion-panel') !== null`)
        const motion = await page.evaluate(`(() => { const panel = getComputedStyle(document.querySelector('#session-companion-panel')); return { properties: panel.transitionProperty, durations: panel.transitionDuration, panelAnimation: getComputedStyle(document.querySelector('#companion-activity')).animationName } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, properties: (decodeString)(record["properties"]), durations: (decodeString)(record["durations"]), panelAnimation: (decodeString)(record["panelAnimation"]) } })
        expect(motion.properties).toBe("opacity, translate")
        expect(motion.durations).toBe("0.14s, 0.22s")
        expect(motion.panelAnimation).toContain("yc-motion-fade")
      } finally { await page.close() }
    }, 30_000)
  })

  describe(`sidebar in ${theme}`, () => {
    test("keeps navigation in the top bar sheet with no rail and no machine footer", async () => {
      const page = await requireBrowser().openPage()
      try {
        for (const width of [1440, 1800, 767]) {
          await page.setViewport(width, 900)
          await page.setColorScheme(theme)
          await page.navigate(chat(theme))
          await until(page, `document.querySelector('.composer-resident textarea') !== null && document.querySelector('.top-bar__switcher') !== null`)
          expect(await page.evaluate(`document.querySelectorAll('.workspace__rail, .workspace__rail-footer, .activity-bar, .bottom-nav').length`)).toBe(0)
          expect(await page.evaluate(`document.querySelector('.workspace__scroll').getBoundingClientRect().width`)).toBeGreaterThanOrEqual(Math.min(width, 320))
          await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
          await until(page, `document.querySelector('.overlay--sessions-sheet .session-row') !== null`)
          await page.evaluate(`Promise.all(document.querySelector('.overlay--sessions-sheet .overlay__surface').getAnimations().map((animation) => animation.finished.catch(() => undefined)))`)
          const sheet = await page.evaluate(`(() => { const sheet = document.querySelector('.overlay--sessions-sheet'), box = sheet.querySelector('.overlay__surface').getBoundingClientRect(); return { overflow: [...sheet.querySelectorAll('*')].filter((element) => element.getClientRects().length > 0 && element.getBoundingClientRect().right > box.right + 0.5).length, inside: box.left >= 0 && box.right <= innerWidth, text: sheet.innerText } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeNumber)(record["overflow"]), inside: (decodeBoolean)(record["inside"]), text: (decodeString)(record["text"]) } })
          expect(sheet.overflow).toBe(0)
          expect(sheet.inside).toBe(true)
          expect(sheet.text).not.toContain("Selected machine")
          expect(sheet.text).not.toContain("Manage connection")
          await page.pressEscape()
          await until(page, `document.querySelector('.overlay--sessions-sheet') === null`)
        }
      } finally { await page.close() }
    }, 30_000)

    test("shows a pending account in the connection status instead of a machine footer", async () => {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(1440, 900)
        await page.setColorScheme(theme)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?account=pending&noSelection=1&theme=${theme}`)
        await until(page, `document.querySelector('.remote-connection')?.getAttribute('aria-label')?.includes('Checking account')`)
        expect(await page.evaluate(`document.querySelector('.remote-connection').getAttribute('aria-label')`)).toContain("Checking account")
      } finally { await page.close() }
    }, 30_000)

    test("signals running, waiting and failed Sessions while every title fits its measured row", async () => {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(1440, 1000)
        await page.setColorScheme(theme)
        await page.navigate(chat(theme, "&priorityPins=1"))
        await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
        await until(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_idle_pinned"]') !== null`)
        await page.evaluate(`window.remoteStatus(['ses_running'], ['ses_fixture'], ['ses_idle_pinned'])`)
        await until(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_idle_pinned"] [data-signal="failed"]') !== null`)
        const rows = await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .session-row')].map((row) => { const signal = row.querySelector('.session-row__signal'), box = row.getBoundingClientRect(); return { id: row.dataset.sessionId, signal: signal?.dataset.signal ?? '', text: signal?.textContent.trim() ?? '', height: box.height, right: Math.round(box.right), animated: signal ? getComputedStyle(signal.querySelector('.session-row__signal-mark')).animationName !== 'none' : false, chips: [...row.querySelectorAll('.chip')].map((chip) => chip.textContent.trim()) } })`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, id: (decodeString)(record["id"]), signal: (decodeString)(record["signal"]), text: (decodeString)(record["text"]), height: (decodeNumber)(record["height"]), right: (decodeNumber)(record["right"]), animated: (decodeBoolean)(record["animated"]), chips: (decodeArray(decodeString))(record["chips"]) } }))
        const byID = Object.fromEntries(rows.map((row) => [row.id, row]))
        expect(byID.ses_running).toMatchObject({ signal: "running", text: "Running", animated: true })
        expect(byID.ses_running?.chips).not.toContain("Running")
        expect(byID.ses_fixture).toMatchObject({ signal: "waiting", text: "Waiting for approval" })
        expect(byID.ses_idle_pinned).toMatchObject({ signal: "failed", text: "Failed" })
        expect(rows.every((row) => row.height >= 36)).toBe(true)
        expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .session-row')].every(row=>{const name=row.querySelector('.session-row__name');return name.getBoundingClientRect().bottom<=row.getBoundingClientRect().bottom&&name.scrollWidth<=name.clientWidth})`)).toBe(true)
        expect(new Set(rows.map((row) => row.right)).size).toBe(1)
        expect(rows[0]?.right).toBe(await page.evaluate(`(() => { const body = document.querySelector('.overlay--sessions-sheet .session-panel'); return Math.round(body.getBoundingClientRect().left + body.clientLeft + body.clientWidth - parseFloat(getComputedStyle(body).paddingRight)) })()`, decodeNumber))
        await page.setReducedMotion(true)
        await page.evaluate(`new Promise((resolve) => setTimeout(resolve, 100))`)
        expect(await page.evaluate(`getComputedStyle(document.querySelector('.overlay--sessions-sheet [data-session-id="ses_running"] .session-row__signal-mark')).animationName`)).toBe("none")
      } finally { await page.close() }
    }, 30_000)
  })
}

function requireBrowser() {
  if (!browser) throw new Error("Browser unavailable")
  return browser
}

async function until(page: Page, expression: string) {
  await page.evaluate(`new Promise((resolve,reject) => { const deadline=performance.now()+8000;const check=()=>{ if(${expression}) {resolve(true);return;} if(performance.now()>deadline) {reject(new Error('Shell condition did not settle'));return;} requestAnimationFrame(check); };check(); })`)
}

async function ready() {
  return fetch(`http://127.0.0.1:${port}/verify/remote.html`).then(response => response.ok, () => false)
}
