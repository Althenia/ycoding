import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"
import { idle, typeText } from "./phone-connected-actions"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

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
  browser = await launchBrowser(chrome, 1363, 936)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

const until = async (page: Page, expression: string, label: string, attempts = 320) => {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const openComponentScreen = async (screen: number, width: number, height: number) => {
  const page = await browser.openPage()
  if (width <= 767) await page.setMobileViewport(width, height)
  else await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded#screen/${screen}`)
  await until(
    page,
    `document.querySelector('[data-component-state="${screen}"]') !== null`,
    `component state screen ${screen} mounted`,
  )
  if (width <= 767) {
    await until(page, `!!document.querySelector('.phone[data-phone-screen="motion"] .pd-reference[data-collection="motion"]') && !!document.querySelector('#checkBar')`, "numbered phone review and real motion examples")
    expect(await page.evaluate(`[document.querySelectorAll('.phone').length, document.querySelectorAll('.app, .workspace__main, #opsNav, .phone-compose').length, document.querySelector('#checkBar').offsetHeight]`)).toEqual([1, 0, 46])
  }
  return page
}

test("guided navigation starts from the index, preserves checks, stops on input and never resumes", async () => {
  const page = await openComponentScreen(135, 375, 812)
  try {
    const open = async () => {
      await page.evaluate(`document.querySelector('#checkBar [data-action="screens"]').click()`)
      await until(page, `document.querySelector('#directory[open] [data-action="guide"]') !== null`, "guided tour launcher")
      await page.evaluate(`document.querySelector('#directory [data-action="guide"]').click()`)
      await until(page, `document.querySelector('#tourBar [role="progressbar"]')?.getAttribute('aria-valuenow') === '1'`, "live transcript guide")
    }
    const before = await page.evaluate(`JSON.stringify([location.href, localStorage.getItem("ycoding.remote.view"), Object.entries(localStorage).filter(([key]) => key.startsWith('ycoding.screen-review:'))])`, decodeString)
    await open()
    expect(await page.evaluate(`document.querySelector('#tourBar').getBoundingClientRect().right <= innerWidth && !document.querySelector('#checkBar')`, decodeBoolean)).toBe(true)
    await page.evaluate(`document.querySelector('#tourBar [aria-label="Next scene"]').click()`)
    await until(page, `document.querySelector('#tourBar [role="progressbar"]')?.getAttribute('aria-valuenow') === '2'`, "second scene")
    await page.evaluate(`document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }))`)
    expect(await page.evaluate(`!!document.querySelector('#tourBar')`, decodeBoolean)).toBe(true)
    await page.evaluate(`document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'x', bubbles: true }))`)
    await until(page, `!document.querySelector('#tourBar') && !!document.querySelector('#checkBar')`, "work restored")
    await open()
    await page.evaluate(`document.querySelector('#tourBar [aria-label="Exit tour"]').click()`)
    await until(page, `!document.querySelector('#tourBar')`, "explicit exit")
    await open()
    for (const name of ["Live transcript", "Jump to a decision", "Ask while you work", "Board", "Timeline", "Interactive answer", "Explore the assembly", "Inspect a part", "Audition a voice", "Live Control", "Draw on screen", "Meeting recap"]) {
      expect(await page.evaluate(`document.querySelector('#tourBar strong')?.textContent`, decodeString)).toBe(name)
      await page.evaluate(`document.querySelector('#tourBar [aria-label="Next scene"]').click()`)
    }
    await until(page, `!document.querySelector('#tourBar') && !!document.querySelector('#checkBar')`, "finished tour")
    await open()
    await page.pressKey("Escape", "Escape", 27)
    await until(page, `!document.querySelector('#tourBar') && !!document.querySelector('#checkBar')`, "keyboard exit")
    await open()
    await page.evaluate(`document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))`)
    await until(page, `!document.querySelector('#tourBar')`, "direct input")
    await page.evaluate(`new Promise(resolve => setTimeout(() => resolve(true), 3100))`)
    expect(await page.evaluate(`!document.querySelector('#tourBar') && !!document.querySelector('[data-component-state="135"]')`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`JSON.stringify([location.href, localStorage.getItem("ycoding.remote.view"), Object.entries(localStorage).filter(([key]) => key.startsWith('ycoding.screen-review:'))])`, decodeString)).toBe(before)
    await page.setReducedMotion(true)
    await open()
    await page.evaluate(`new Promise(resolve => setTimeout(() => resolve(true), 3100))`)
    expect(await page.evaluate(`document.querySelector('#tourBar strong').innerText`)).toBe("Live transcript")
    await page.evaluate(`document.querySelector('#tourBar [aria-label="Next scene"]').click()`)
    expect(await page.evaluate(`document.querySelector('#tourBar strong').innerText`)).toBe("Jump to a decision")
    await page.evaluate(`document.querySelector('#tourBar [aria-label="Open Live transcript"]').click()`)
    await until(page, `location.hash === '#screen/24' && !!document.querySelector('.phone[data-phone-screen="transcript"] .meeting-live-grid') && !document.querySelector('#tourBar')`, "open the actual transcript without recording")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally {
    await page.close()
  }
}, 30_000)

test("#135 matches v3 standalone suite layout at 375x812 with 4 mint/cyan/lilac/rose cards in one column", async () => {
  const page = await openComponentScreen(135, 375, 812)
  try {
    const metrics = await page.evaluate(`(() => {
      const panel = document.querySelector('[data-component-state="135"]')
      const scrollHost = document.querySelector('.workspace__scroll')
      const heading = panel.querySelector('.component-state__title')
      const kicker = panel.querySelector('.component-state__kicker')
      const back = panel.querySelector('.component-state__back')
      const inlineNav = panel.querySelector('.component-state__nav')
      const summary = panel.querySelector('.component-state__summary')
      const composer = document.querySelector('.composer-resident:not(.route-panel--idle)')
      const progress = panel.querySelector('.component-state__progress')
      const wave = panel.querySelector('.component-state__wave')
      const grid = panel.querySelector('.component-state__swatches')
      const swatches = [...panel.querySelectorAll('.component-state__swatch')]
      const bars = [...panel.querySelectorAll('.component-state__swatch-bar')]
      const panelRect = panel.getBoundingClientRect()
      const headingRect = heading ? heading.getBoundingClientRect() : null
      const backRect = back ? back.getBoundingClientRect() : null
      const firstRect = swatches[0] ? swatches[0].getBoundingClientRect() : null
      const secondRect = swatches[1] ? swatches[1].getBoundingClientRect() : null
      const barRect = bars[0] ? bars[0].getBoundingClientRect() : null
      const composerRect = composer ? composer.getBoundingClientRect() : null
      const progressRect = progress ? progress.getBoundingClientRect() : null
      const waveRect = wave ? wave.getBoundingClientRect() : null
      const gridStyle = grid ? getComputedStyle(grid) : null
      return {
        panelHeight: panelRect.height,
        panelOverflowX: panel.scrollWidth - panel.clientWidth,
        docOverflowX: document.documentElement.scrollWidth - window.innerWidth,
        scrollHostHidden: scrollHost ? scrollHost.hidden || getComputedStyle(scrollHost).display === 'none' : true,
        inlineNavPresent: inlineNav !== null,
        summaryPresent: summary !== null,
        composerOverlaid: composerRect ? composerRect.height > 0 && composerRect.width > 0 : false,
        progressVisible: progressRect ? progressRect.width >= 100 && progressRect.height >= 6 : false,
        waveVisible: waveRect ? waveRect.width >= 12 && waveRect.height >= 12 : false,
        kickerText: kicker ? kicker.textContent.trim() : '',
        headingText: heading ? heading.textContent.trim() : '',
        headingVisible: headingRect ? headingRect.top >= panelRect.top && headingRect.bottom <= Math.min(panelRect.bottom, 812) : false,
        backText: back ? back.textContent.trim() : '',
        backVisible: backRect ? backRect.top >= panelRect.top && backRect.bottom <= Math.min(panelRect.bottom, 812) : false,
        swatchCount: swatches.length,
        swatchLabels: swatches.map((el) => el.textContent.trim()).join(','),
        cardWidth: firstRect ? firstRect.width : 0,
        cardHeight: firstRect ? firstRect.height : 0,
        barWidth: barRect ? barRect.width : 0,
        barHeight: barRect ? barRect.height : 0,
        oneColumn: firstRect && secondRect ? Math.abs(firstRect.left - secondRect.left) <= 1 && secondRect.top > firstRect.bottom : false,
        gridGapPx: gridStyle ? parseFloat(gridStyle.rowGap || gridStyle.gap || '0') : 0,
        firstCardVisible: firstRect ? firstRect.top >= panelRect.top && firstRect.bottom <= Math.min(panelRect.bottom, 812) : false,
      }
    })()`, decodeRecord)

    expect(decodeNumber(metrics.panelHeight)).toBeGreaterThanOrEqual(450)
    expect(decodeNumber(metrics.panelOverflowX)).toBeLessThanOrEqual(1)
    expect(decodeNumber(metrics.docOverflowX)).toBeLessThanOrEqual(1)
    expect(decodeBoolean(metrics.scrollHostHidden)).toBe(true)
    expect(decodeBoolean(metrics.inlineNavPresent)).toBe(false)
    expect(decodeString(metrics.kickerText)).toBe("COMPONENT STATES")
    expect(decodeString(metrics.headingText)).toBe("Motion & typography")
    expect(decodeBoolean(metrics.headingVisible)).toBe(true)
    expect(decodeBoolean(metrics.summaryPresent)).toBe(false)
    expect(decodeString(metrics.backText)).toContain("All pages")
    expect(decodeBoolean(metrics.backVisible)).toBe(true)
    expect(decodeBoolean(metrics.composerOverlaid)).toBe(false)
    expect(decodeBoolean(metrics.progressVisible)).toBe(true)
    expect(decodeBoolean(metrics.waveVisible)).toBe(true)
    expect(decodeNumber(metrics.swatchCount)).toBe(4)
    expect(decodeString(metrics.swatchLabels)).toBe("mint,cyan,lilac,rose")
    expect(Math.abs(decodeNumber(metrics.cardWidth) - 339)).toBeLessThanOrEqual(2)
    expect(Math.abs(decodeNumber(metrics.barWidth) - 297)).toBeLessThanOrEqual(2)
    expect(Math.abs(decodeNumber(metrics.barHeight) - 50)).toBeLessThanOrEqual(2)
    expect(decodeBoolean(metrics.oneColumn)).toBe(true)
    expect(Math.abs(decodeNumber(metrics.gridGapPx) - 14)).toBeLessThanOrEqual(1)
    expect(decodeBoolean(metrics.firstCardVisible)).toBe(true)
    await page.evaluate(`document.querySelector('.component-state__back').click()`)
    await until(page, `!!document.querySelector('#directory:modal .screen-link.here [data-screen="135"]')`, "all pages returns to the selected review row")
    await page.pressEscape()
    await until(page, `document.activeElement === document.querySelector('.component-state__back')`, "phone component opener focus")
  } finally {
    await page.close()
  }
}, 45_000)

test("#130–135 reveal only the selected rail row on entry, resize and clearing search without moving focus or content", async () => {
  const page = await openComponentScreen(130, 1363, 936)
  const visible = `(() => {
    const rail = document.querySelector('.component-state__rail')
    const row = rail.querySelector('[aria-current=page]')
    const search = rail.querySelector('input')
    const box = rail.getBoundingClientRect()
    const hit = node => {
      const r = node.getBoundingClientRect()
      return r.top >= box.top && r.bottom <= box.bottom && node.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
    }
    return [row.innerText.trim(), hit(row), hit(search), document.documentElement.scrollWidth - innerWidth]
  })()`
  const offsets = `[window.scrollY, document.querySelector('.component-state__body').scrollTop, document.querySelector('.workspace__scroll').scrollTop]`
  try {
    for (const id of [130, 131, 132, 133, 134, 135]) {
      if (id !== 130) await page.evaluate(`location.hash = '#screen/${id}'`)
      await until(page, `!!document.querySelector('[data-component-state="${id}"]') && document.querySelector('#checkBar').textContent.includes('${id} / 135')`, `selected #${id}`)
      await idle(page)
      const title = await page.evaluate(`document.querySelector('#checkBar strong').textContent`, decodeString)
      expect(await page.evaluate(visible)).toEqual([title, true, true, 0])
      await page.setReducedMotion(id % 2 === 0)
      await page.setViewport(950, 620)
      await page.evaluate(`document.documentElement.style.fontSize = '125%'`)
      await idle(page)
      expect(await page.evaluate(visible)).toEqual([title, true, true, 0])
      await page.wheel(770, 320, 0, 150)
      await idle(page)
      const before = await page.evaluate(offsets)
      await page.evaluate(`document.querySelector('.component-state__search').focus()`)
      await typeText(page, "zz")
      expect(await page.evaluate(`document.querySelectorAll('.component-state__rail-item').length`)).toBe(0)
      await page.pressKey("Backspace", "Backspace", 8)
      await page.pressKey("Backspace", "Backspace", 8)
      await idle(page)
      expect(await page.evaluate(visible)).toEqual([title, true, true, 0])
      expect(await page.evaluate(`document.activeElement.matches('.component-state__search')`)).toBe(true)
      expect(await page.evaluate(offsets)).toEqual(before)
      await page.evaluate(`document.documentElement.style.removeProperty('font-size')`)
      await page.setViewport(1363, 936)
      await idle(page)
      expect(await page.evaluate(visible)).toEqual([title, true, true, 0])
    }
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 60_000)

test("#135 arranges 4 cards across at 1363x936 and preserves draft and All pages return", async () => {
  const page = await openComponentScreen(134, 1363, 936)
  try {
    await until(page, `document.querySelector('.composer-resident textarea.composer__input:not(:disabled)') !== null`, "composer ready")
    await page.evaluate(`(() => {
      const input = document.querySelector('.composer-resident textarea.composer__input')
      input.focus()
      input.value = 'Keep this draft across 130-135'
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })()`)

    await page.evaluate(`location.hash = '#screen/135'`)
    await until(page, `document.querySelector('[data-component-state="135"] .component-state__back') !== null`, "screen 135 mounted with All pages")
    const wide = await page.evaluate(`(() => {
      const swatches = [...document.querySelectorAll('[data-component-state="135"] .component-state__swatch')]
      const rects = swatches.map((el) => el.getBoundingClientRect())
      const oneRow = rects.length === 4 && rects.every((r) => Math.abs(r.top - rects[0].top) <= 1)
      const rail = document.querySelector('[data-component-state="135"] .component-state__rail')
      const railRect = rail ? rail.getBoundingClientRect() : null
      return {
        overflowX: document.documentElement.scrollWidth - window.innerWidth,
        count: rects.length,
        oneRow,
        railVisible: railRect ? railRect.width >= 180 && railRect.height >= 200 : false,
        filterPresent: document.querySelector('[data-component-state="135"] [aria-label="Filter component pages"]') !== null,
        draft: document.querySelector('.composer-resident textarea.composer__input')?.value ?? '',
      }
    })()`, decodeRecord)
    expect(decodeNumber(wide.overflowX)).toBeLessThanOrEqual(1)
    expect(decodeNumber(wide.count)).toBe(4)
    expect(decodeBoolean(wide.oneRow)).toBe(true)
    expect(decodeBoolean(wide.railVisible)).toBe(true)
    expect(decodeBoolean(wide.filterPresent)).toBe(true)
    expect(decodeString(wide.draft)).toBe("Keep this draft across 130-135")

    await page.evaluate(`document.querySelector('[data-component-state="135"] .component-state__close').click()`)
    await until(page, `document.querySelector('[data-component-state="135"]') === null`, "component state closed")
    const scrollRestored = await page.evaluate(`!document.querySelector('.workspace__scroll')?.hidden`, decodeBoolean)
    expect(scrollRestored).toBe(true)
    const draftAfter = await page.evaluate(`document.querySelector('.composer-resident textarea.composer__input')?.value ?? ''`, decodeString)
    expect(draftAfter).toBe("Keep this draft across 130-135")

    await page.evaluate(`location.hash = '#screen/135'`)
    await until(page, `document.querySelector('[data-component-state="135"] .component-state__back') !== null`, "screen 135 reopened")
    const reviewBarVisible = await page.evaluate(`document.querySelector('#checkBar [data-action="prev"]') !== null && document.querySelector('#checkBar [data-action="next"]') !== null`, decodeBoolean)
    expect(reviewBarVisible).toBe(true)
    await page.evaluate(`document.querySelector('#checkBar [data-action="prev"]').click()`)
    await until(page, `document.querySelector('[data-component-state="134"]') !== null`, "review bar prev moved to 134")
    await page.evaluate(`document.querySelector('#checkBar [data-action="next"]').click()`)
    await until(page, `document.querySelector('[data-component-state="135"]') !== null`, "review bar next returned to 135")
    await page.evaluate(`document.querySelector('[data-component-state="135"] .component-state__back').click()`)
    await until(page, `document.querySelector('[role="dialog"], dialog[open]') !== null`, "All pages screen index opened")
  } finally {
    await page.close()
  }
}, 45_000)

test("#135 keeps all 4 swatch cards on one row at 950x816 without pushing the specimen card below y=408", async () => {
  const page = await openComponentScreen(135, 950, 816)
  try {
    const tablet = await page.evaluate(`(() => {
      const swatches = [...document.querySelectorAll('[data-component-state="135"] .component-state__swatch')]
      const rects = swatches.map((el) => el.getBoundingClientRect())
      const bars = [...document.querySelectorAll('[data-component-state="135"] .component-state__swatch-bar')]
      const surface = document.querySelector('[data-component-state="135"] .component-state__surface')
      return {
        overflowX: document.documentElement.scrollWidth - window.innerWidth,
        count: rects.length,
        oneRow: rects.length === 4 && rects.every((r) => Math.abs(r.top - rects[0].top) <= 1),
        minBarHeight: bars.length ? Math.min(...bars.map((el) => Math.round(el.getBoundingClientRect().height))) : 0,
        surfaceTop: surface ? Math.round(surface.getBoundingClientRect().top) : 9999,
      }
    })()`, decodeRecord)
    expect(decodeNumber(tablet.overflowX)).toBeLessThanOrEqual(1)
    expect(decodeNumber(tablet.count)).toBe(4)
    expect(decodeBoolean(tablet.oneRow)).toBe(true)
    expect(Math.abs(decodeNumber(tablet.minBarHeight) - 50)).toBeLessThanOrEqual(2)
    expect(decodeNumber(tablet.surfaceTop)).toBeLessThan(408)
  } finally {
    await page.close()
  }
}, 45_000)

test("#130-134 use 39px action heights, vertical #131 selector stack, and inline #134 composer spacing without overlap", async () => {
  const page = await openComponentScreen(131, 1363, 936)
  try {
    const s131 = await page.evaluate(`(() => {
      const panel = document.querySelector('[data-component-state="131"]')
      const fields = [...panel.querySelectorAll('.component-state__grid > .component-state__field, .component-state__grid > .component-state__switch-row')]
      const stacked = fields.length >= 4 && fields.every((el, i) => i === 0 || el.getBoundingClientRect().top >= fields[i - 1].getBoundingClientRect().bottom - 1)
      const seg = panel.querySelector('.component-state__seg')
      const segRect = seg ? seg.getBoundingClientRect() : null
      return {
        stacked,
        fieldCount: fields.length,
        segHeight: segRect ? Math.round(segRect.height) : 0,
      }
    })()`, decodeRecord)
    expect(decodeBoolean(s131.stacked)).toBe(true)
    expect(decodeNumber(s131.fieldCount)).toBeGreaterThanOrEqual(4)
    expect(Math.abs(decodeNumber(s131.segHeight) - 42)).toBeLessThanOrEqual(2)

    await page.evaluate(`location.hash = '#screen/130'`)
    await until(page, `document.querySelector('[data-component-state="130"]') !== null`, "screen 130 mounted")
    const btnHeight = await page.evaluate(`Math.round(document.querySelector('[data-component-state="130"] .component-state__row .button').getBoundingClientRect().height)`, decodeNumber)
    expect(Math.abs(btnHeight - 39)).toBeLessThanOrEqual(2)

    await page.evaluate(`location.hash = '#screen/134'`)
    await until(page, `document.querySelector('[data-component-state="134"]') !== null && document.querySelector('.composer-resident:not(.route-panel--idle)') !== null`, "screen 134 and composer mounted")
    const s134 = await page.evaluate(`(() => {
      const body = document.querySelector('[data-component-state="134"] .component-state__body')
      body.scrollTop = body.scrollHeight
      const surface = document.querySelector('[data-component-state="134"] .component-state__surface').getBoundingClientRect()
      const composer = document.querySelector('.composer-resident:not(.route-panel--idle)').getBoundingClientRect()
      const status = document.querySelector('[data-component-state="134"] .component-state__status')
      return {
        gapPx: composer.top - surface.bottom,
        statusVisible: status ? status.getBoundingClientRect().height > 0 : false,
      }
    })()`, decodeRecord)
    expect(decodeNumber(s134.gapPx)).toBeGreaterThanOrEqual(8)
    expect(decodeBoolean(s134.statusVisible)).toBe(true)
  } finally {
    await page.close()
  }
}, 45_000)

test("#135 renders motion illustration without claiming live audio and disables animation under reduced motion", async () => {
  const page = await openComponentScreen(135, 1363, 936)
  try {
    const wave = await page.evaluate(`(() => {
      const el = document.querySelector('[data-component-state="135"] .component-state__wave')
      const bars = el ? [...el.querySelectorAll('i')] : []
      const rect = el ? el.getBoundingClientRect() : null
      const progress = document.querySelector('[data-component-state="135"] .component-state__progress')
      const progRect = progress ? progress.getBoundingClientRect() : null
      const barStyle = bars[0] ? getComputedStyle(bars[0]) : null
      return {
        barCount: bars.length,
        waveHeight: rect ? Math.round(rect.height) : 0,
        ariaLabel: el ? el.getAttribute('aria-label') ?? '' : '',
        source: el ? el.getAttribute('data-source') ?? '' : '',
        audio: el ? el.getAttribute('data-audio') ?? '' : '',
        normalAnimName: barStyle ? barStyle.animationName : '',
        progressWidth: progRect ? Math.round(progRect.width) : 0,
        progressHeight: progRect ? Math.round(progRect.height) : 0,
      }
    })()`, decodeRecord)
    expect(decodeNumber(wave.barCount)).toBeGreaterThanOrEqual(12)
    expect(decodeNumber(wave.waveHeight)).toBeGreaterThanOrEqual(28)
    expect(decodeString(wave.ariaLabel)).toBe("Motion illustration (no live audio)")
    expect(decodeString(wave.ariaLabel)).not.toContain("Live audio")
    expect(decodeString(wave.source)).toBe("illustration")
    expect(decodeString(wave.audio)).toBe("none")
    expect(decodeNumber(wave.progressWidth)).toBeGreaterThanOrEqual(300)
    expect(Math.abs(decodeNumber(wave.progressHeight) - 7)).toBeLessThanOrEqual(2)

    await page.evaluate(`document.documentElement.dataset.motion = 'off'`)
    const reducedAnim = await page.evaluate(
      `getComputedStyle(document.querySelector('[data-component-state="135"] .component-state__wave i')).animationName`,
      decodeString,
    )
    expect(reducedAnim).toBe("none")
  } finally {
    await page.close()
  }
}, 45_000)
