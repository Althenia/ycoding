import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtemp } from "node:fs/promises"
import { join } from "node:path"
import { tmpdir } from "node:os"
import { launchBrowser, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4387
const goalPanel = (width: number) => width < 768 ? ".session-status__goal-sheet" : ".session-status__goal-popover"
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
let captures: string

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 60 && !(await ready()); index++) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 1440, 900)
  const directory = process.env.YCODING_WEB_CAPTURE_DIR ?? tmpdir()
  captures = await mkdtemp(join(directory, "composer-verify-"))
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

test("the Session companion keeps the conversation and editable draft visible", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 844)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?ledger=1&view=chat&theme=light`)
    await wait(page, `document.querySelector('.companion-context-trigger') && document.querySelector('.composer__input')`)
    await page.evaluate(`(() => { const input = document.querySelector('.composer__input'); input.value = 'Keep this draft'; input.dispatchEvent(new Event('input', { bubbles: true })); document.querySelector('.companion-context-trigger').click(); })()`)
    await wait(page, `document.querySelector('#companion-context:not([hidden])')`)
    expect(await page.evaluate(`(() => { const input = document.querySelector('.composer__input'), panel = document.querySelector('#session-companion-panel'), transcript = document.querySelector('.transcript'); const a = input.getBoundingClientRect(), b = panel.getBoundingClientRect(), t = transcript.getBoundingClientRect(); return input.value === 'Keep this draft' && input.checkVisibility() && transcript.checkVisibility() && a.height > 0 && t.height > 0 && b.height > 0 && a.bottom <= b.top && !input.inert && !document.querySelector('dialog[open]'); })()`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
})

test("the companion lists pending decisions without duplicating their controls", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1280, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=permission-guardrail-hard-review-form-requests-1440`)
    await wait(page, `document.querySelector('.companion-context-trigger') && document.querySelector('.request')`)
    await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
    await wait(page, `document.querySelector('#session-companion-panel [role="tab"]')`)
    await page.evaluate(`[...document.querySelectorAll('#session-companion-panel [role="tab"]')].find(tab => tab.textContent.includes('Activity')).click()`)
    await wait(page, `document.querySelector('#session-companion-panel [aria-label="Pending decisions"]')`)
    expect(await page.evaluate(`(() => { const summary = document.querySelector('#session-companion-panel [aria-label="Pending decisions"]'); return summary.textContent.includes('permission:') && summary.textContent.includes('guardrail:') && !summary.querySelector('button,input,textarea,select'); })()`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
})

test("opening the companion keeps Send on the primary row and moves crowded controls into the disclosure", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1280, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?ledger=1&view=chat&theme=light`)
    await wait(page, `document.querySelector('.companion-context-trigger') && document.querySelector('.composer__controls .session-status__goal-trigger')`)
    await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
    await wait(page, `document.querySelector('#companion-context:not([hidden])') && document.querySelector('.composer-toolbar__more:not([hidden])')`)
    const primary = `(() => {
      const bar = document.querySelector('.composer-toolbar'), bounds = bar.getBoundingClientRect();
      const rects = ['.composer__attach', '.composer-toolbar__more', '.mini-composer__send'].map(selector => bar.querySelector(selector).getBoundingClientRect());
      return rects.every(rect => rect.width >= 24 && rect.height >= 24 && rect.left >= bounds.left && rect.right <= bounds.right) &&
        Math.max(...rects.map(rect => rect.top)) < Math.min(...rects.map(rect => rect.bottom)) &&
        rects[0].right <= rects[1].left && rects[1].right <= rects[2].left && Math.abs(rects[2].right - bounds.right) <= 1;
    })()`
    expect(await page.evaluate(primary, decodeBoolean)).toBe(true)
    await page.evaluate(`document.querySelector('.composer-toolbar__more').click()`)
    expect(await page.evaluate(`(() => {
      const trigger = document.querySelector('.composer-toolbar__more'), panel = document.getElementById(trigger.getAttribute('aria-controls'));
      const box = panel.getBoundingClientRect(), model = panel.querySelector('.model-control__trigger'), modelName = model.querySelector('.model-control__name').textContent.trim();
      const selectors = ['.mini-picker__trigger', '.model-control__trigger', '.composer__effort', '.composer__context-trigger', '.session-status__autonomous-trigger', '.session-status__goal-trigger'];
      return trigger.getAttribute('aria-expanded') === 'true' && box.top >= 0 && box.left >= 0 && box.right <= innerWidth &&
        box.bottom <= trigger.getBoundingClientRect().top && selectors.every(selector => panel.querySelector(selector)?.checkVisibility({checkVisibilityCSS:true})) &&
        modelName.length > 0 && model.getAttribute('aria-description')?.includes(modelName);
    })()`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(primary, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 60_000)

test("composer is one 20px card whose draft field has no inner outline and whose border shows draft focus", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount .mini-composer__input-wrap') !== null`)
    const read = () => page.evaluate(`(() => { const mount=document.querySelector('.mini-composer__mount'), row=getComputedStyle(mount.querySelector('.composer__row')), wrap=getComputedStyle(mount.querySelector('.mini-composer__input-wrap')), disclosure=mount.querySelector('.composer__attachment-disclosure').getBoundingClientRect(); return { card:row.borderTopLeftRadius, field:wrap.borderTopLeftRadius, fieldBorder:wrap.borderTopWidth, border:row.borderTopColor, visibleDisclosure:disclosure.width>1 && disclosure.height>1 } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, card: (decodeString)(record["card"]), field: (decodeString)(record["field"]), fieldBorder: (decodeString)(record["fieldBorder"]), border: (decodeString)(record["border"]), visibleDisclosure: (decodeBoolean)(record["visibleDisclosure"]) } })
    const rest = await read()
    expect(rest).toMatchObject({ card: "20px", field: "0px", fieldBorder: "0px", visibleDisclosure: false })
    await page.evaluate(`document.querySelector('.mini-composer__mount .composer__input').focus()`)
    const focused = await read()
    expect(focused.border).not.toBe(rest.border)
  } finally { await page.close() }
})

test("CDP media choices survive changes to independent media features", async () => {
  const page = await browser!.openPage()
  const state = () => page.evaluate(`({ reduced:matchMedia('(prefers-reduced-motion: reduce)').matches, dark:matchMedia('(prefers-color-scheme: dark)').matches, forced:matchMedia('(forced-colors: active)').matches, coarse:matchMedia('(pointer: coarse)').matches, touch:navigator.maxTouchPoints })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, reduced: (decodeBoolean)(record["reduced"]), dark: (decodeBoolean)(record["dark"]), forced: (decodeBoolean)(record["forced"]), coarse: (decodeBoolean)(record["coarse"]), touch: (decodeNumber)(record["touch"]) } })
  try {
    await page.setReducedMotion(true)
    await page.setColorScheme("dark")
    expect(await state()).toMatchObject({ reduced: true, dark: true })
    await page.setForcedColors(true)
    await page.setCoarsePointer(true)
    expect(await state()).toEqual({ reduced: true, dark: true, forced: true, coarse: true, touch: 1 })
    await page.setColorScheme("light")
    expect(await state()).toEqual({ reduced: true, dark: false, forced: true, coarse: true, touch: 1 })
    await page.setReducedMotion(false)
    expect(await state()).toEqual({ reduced: false, dark: false, forced: true, coarse: true, touch: 1 })
    await page.setForcedColors(false)
    expect(await state()).toEqual({ reduced: false, dark: false, forced: false, coarse: true, touch: 1 })
    await page.setCoarsePointer(false)
    expect(await state()).toEqual({ reduced: false, dark: false, forced: false, coarse: false, touch: 0 })
    await page.setReducedMotion(true)
    expect(await state()).toEqual({ reduced: true, dark: false, forced: false, coarse: false, touch: 0 })
  } finally { await page.close() }
})

test("CDP pages default to normal motion without overriding native mobile touch media", async () => {
  const first = await browser!.openPage()
  const page = await browser!.openPage()
  try {
    await first.setReducedMotion(true)
    expect(await page.evaluate(`({ reduced:matchMedia('(prefers-reduced-motion: reduce)').matches, normal:matchMedia('(prefers-reduced-motion: no-preference)').matches })`)).toEqual({ reduced: false, normal: true })
    await page.setMobileViewport(390, 844)
    await page.setColorScheme("dark")
    await page.setForcedColors(false)
    expect(await page.evaluate(`({ normal:matchMedia('(prefers-reduced-motion: no-preference)').matches, coarse:matchMedia('(pointer: coarse)').matches, touch:navigator.maxTouchPoints })`)).toEqual({ normal: true, coarse: true, touch: 5 })
    await page.setReducedMotion(true)
    expect(await page.evaluate(`({ reduced:matchMedia('(prefers-reduced-motion: reduce)').matches, coarse:matchMedia('(pointer: coarse)').matches, touch:navigator.maxTouchPoints })`)).toEqual({ reduced: true, coarse: true, touch: 5 })
    expect(await first.evaluate(`matchMedia('(prefers-reduced-motion: reduce)').matches`)).toBe(true)
  } finally { await page.close(); await first.close() }
})

for (const [width, height] of [[390, 844], [1440, 900]]) for (const theme of ["light", "dark"]) {
  test(`selected Session speed and context share one stable composer row and accessible details at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      if (width === 390) await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__row') !== null`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      const baseline = await page.evaluate(`(() => { const mount=document.querySelector('.mini-composer__mount'); return { row:mount.querySelector('.composer__row').getBoundingClientRect().height, controls:mount.querySelector('.composer__controls').getBoundingClientRect().height, mobile:mount.querySelector('.composer__mobile-trigger')?.getBoundingClientRect().height ?? 0 }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, row: (decodeNumber)(record["row"]), controls: (decodeNumber)(record["controls"]), mobile: (decodeNumber)(record["mobile"]) } })
      await page.evaluate(`window.composerSetDiagnostics('known')`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__speed')?.textContent?.includes('6,000 tok/s') === true`)
      const layout = await page.evaluate(`(() => { const mount=document.querySelector('.mini-composer__mount'), ring=mount.querySelector('.composer__context-trigger'), mobile=mount.querySelector('.composer__mobile-trigger'), model=mount.querySelector('.model-control__trigger'), speed=mount.querySelector('.composer__speed'), controls=mount.querySelector('.composer__controls'); return { row:mount.querySelector('.composer__row').getBoundingClientRect().height, controls:controls.getBoundingClientRect().height, mobile:mount.querySelector('.composer__mobile-trigger')?.getBoundingClientRect().height ?? 0, speed:speed?.textContent ?? '', ring:!!ring, ringAfterModel:!!ring && !!model && ring.getBoundingClientRect().left>=model.getBoundingClientRect().right-1, inFooter:!!speed && controls.contains(speed) && speed.getBoundingClientRect().right<=controls.getBoundingClientRect().right+1, mobileRing:!!mobile?.querySelector('.composer__mobile-context-ring'), tapHeight:mobile?.getBoundingClientRect().height ?? 0, overflow:document.documentElement.scrollWidth>innerWidth }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, row: (decodeNumber)(record["row"]), controls: (decodeNumber)(record["controls"]), mobile: (decodeNumber)(record["mobile"]), speed: (decodeString)(record["speed"]), ring: (decodeBoolean)(record["ring"]), ringAfterModel: (decodeBoolean)(record["ringAfterModel"]), inFooter: (decodeBoolean)(record["inFooter"]), mobileRing: (decodeBoolean)(record["mobileRing"]), tapHeight: (decodeNumber)(record["tapHeight"]), overflow: (decodeBoolean)(record["overflow"]) } })
      expect(layout.speed).toContain("6,000 tok/s")
      expect(layout.row).toBe(baseline.row)
      expect(layout.controls).toBe(baseline.controls)
      expect(layout.overflow).toBe(false)
      const arc = await page.evaluate(`Number(document.querySelector('.mini-composer__mount .composer__context-ring-progress')?.getAttribute('stroke-dasharray')?.split(' ')[0])`)
      expect(arc).toBeGreaterThan(28)
      expect(arc).toBeLessThan(30)
      if (width === 390) {
        expect(layout.mobile).toBe(baseline.mobile)
        expect(layout.mobileRing).toBe(true)
        expect(layout.tapHeight).toBeGreaterThanOrEqual(44)
        await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.click()`)
        await wait(page, `document.querySelector('.composer__selection-sheet .composer__context-summary') !== null`)
        const sheet = await page.evaluate(`(() => { const summary=document.querySelector('.composer__selection-sheet .composer__context-summary'), bar=summary?.querySelector('.composer__context-bar'), fill=summary?.querySelector('.composer__context-bar-fill'); return { text:summary?.textContent ?? '', fraction:bar && fill ? fill.getBoundingClientRect().width/bar.getBoundingClientRect().width : 0, nestedButton:!!document.querySelector('.composer__mobile-trigger button') }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), fraction: (decodeNumber)(record["fraction"]), nestedButton: (decodeBoolean)(record["nestedButton"]) } })
        expect(sheet.text).toContain("Context window")
        expect(sheet.text).toContain("29% used · 71% left")
        expect(sheet.text).toContain("74K / 258K tokens")
        expect(sheet.fraction).toBeGreaterThan(0.28)
        expect(sheet.fraction).toBeLessThan(0.30)
        expect(sheet.nestedButton).toBe(false)
      } else {
        expect(layout.ring).toBe(true)
        expect(layout.ringAfterModel).toBe(true)
        expect(layout.inFooter).toBe(true)
        expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__speed-trend')?.textContent ?? ''`)).toContain("▄█")
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.dispatchEvent(new MouseEvent('mouseenter', { bubbles: true }))`)
        await wait(page, `document.querySelector('.composer__context-popover')?.textContent?.includes('29% used') === true`)
        const hover = await page.evaluate(`(() => ({ text:document.querySelector('.composer__context-popover')?.textContent ?? '', name:document.querySelector('.composer__context-trigger')?.getAttribute('aria-label') ?? '', row:document.querySelector('.composer__row').getBoundingClientRect().height }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), name: (decodeString)(record["name"]), row: (decodeNumber)(record["row"]) } })
        expect(hover.text).toContain("Context window")
        expect(hover.text).toContain("29% used · 71% left")
        expect(hover.text).toContain("74K / 258K tokens")
        expect(hover.name).toContain("29% used")
        expect(hover.row).toBe(baseline.row)
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.dispatchEvent(new MouseEvent('mouseleave', { bubbles: true }))`)
        await wait(page, `document.querySelector('.composer__context-popover') === null`)
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.focus()`)
        await wait(page, `document.querySelector('.composer__context-popover') !== null`)
        await page.pressEscape()
        await wait(page, `document.querySelector('.composer__context-popover') === null`)
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.click()`)
        expect(await page.evaluate(`document.querySelector('.composer__context-popover') === null`)).toBe(true)
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.dispatchEvent(new MouseEvent('mouseenter', { bubbles: true }))`)
        await wait(page, `document.querySelector('.composer__context-popover') !== null`)
        expect(await page.evaluate(`getComputedStyle(document.querySelector('.composer__context-popover')).animationDuration`)).toBe("0.14s")
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.dispatchEvent(new MouseEvent('mouseleave', { bubbles: true }))`)
        await wait(page, `document.querySelector('.composer__context-popover') === null`)
        await page.setReducedMotion(true)
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.dispatchEvent(new MouseEvent('mouseenter', { bubbles: true }))`)
        await wait(page, `document.querySelector('.composer__context-popover') !== null`)
        expect(await page.evaluate(`getComputedStyle(document.querySelector('.composer__context-popover')).animationDuration`)).toBe("0s")
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.dispatchEvent(new MouseEvent('mouseleave', { bubbles: true }))`)
        await wait(page, `document.querySelector('.composer__context-popover') === null`)
        await page.setReducedMotion(false)
        await page.evaluate(`document.querySelector('.composer__context-trigger')?.dispatchEvent(new MouseEvent('mouseenter', { bubbles: true }))`)
        await wait(page, `document.querySelector('.composer__context-popover') !== null`)
        await page.evaluate(`Promise.all([...document.querySelector('.composer__context-popover').getAnimations()].map(animation => animation.finished.catch(() => {})))`)
      }
      await Bun.write(join(captures, `composer-status-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
      if (width === 390) await page.pressEscape()
      await page.evaluate(`window.composerSetDiagnostics('estimated')`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__speed')?.textContent?.includes('≈ 6,000 tok/s') === true`)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__mobile-speed')?.textContent ?? null`)).toBe(width === 390 ? "≈ 6,000 tok/s" : null)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__speed')?.getAttribute('aria-label') ?? ''`)).toContain("Estimated")
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__speed-trend') === null`)).toBe(true)
      await page.evaluate(`window.composerSetDiagnostics('unreported')`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__speed') === null`)
      await page.evaluate(`window.composerSetDiagnostics('mismatch')`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__speed') === null`)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__context-trigger,.mini-composer__mount .composer__mobile-context-ring') !== null`)).toBe(false)
      await page.evaluate(`window.composerSetDiagnostics('unknown')`)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__speed') !== null`)).toBe(false)
    } finally { await page.evaluate(`localStorage.removeItem('ycoding.remote.composer-collapsed')`).catch(() => {}); await page.close() }
  }, 60_000)
}

test("Session composer dock collapses accessibly, persists, releases transcript height, and expands for decisions and palette drafts", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html`)
    await page.evaluate(`localStorage.removeItem('ycoding.remote.composer-collapsed')`)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
    await wait(page, `document.querySelector('.composer__dock-toggle') !== null`)
    await page.evaluate(`if (document.querySelector('.composer__dock-toggle').getAttribute('aria-expanded') !== 'true') document.querySelector('.composer__dock-toggle').click()`)
    const reserve = `parseFloat(getComputedStyle(document.querySelector('.workspace__main')).getPropertyValue('--yc-composer-reserve')) || 0`
    const before = await page.evaluate(`(() => ({ height:document.querySelector('.workspace__scroll').getBoundingClientRect().height, scroll:document.querySelector('.workspace__scroll').scrollHeight, reserve:${reserve}, composer:document.querySelector('.composer').getBoundingClientRect().height }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), scroll: (decodeNumber)(record["scroll"]), reserve: (decodeNumber)(record["reserve"]), composer: (decodeNumber)(record["composer"]) } })
    expect(await page.evaluate(`document.querySelector('.composer__dock-toggle').tabIndex`)).toBe(0)
    await page.evaluate(`document.querySelector('.composer__input').focus(); document.querySelector('.composer__dock-toggle').click()`)
    await wait(page, `document.querySelector('.composer--collapsed') !== null`)
    // The dock's grid-row transition runs for --yc-dur-base; measure the settled geometry.
    await wait(page, `document.querySelector('.composer__body').getBoundingClientRect().height === 0`)
    expect(await page.evaluate(`document.activeElement === document.querySelector('.composer__dock-toggle')`)).toBe(true)
    const collapsed = await page.evaluate(`(() => { const dock=document.querySelector('.composer'), body=dock.querySelector('.composer__body'), toggle=dock.querySelector('.composer__dock-toggle'), handle=dock.querySelector('.composer__dock'), slot=dock.querySelector('.composer__dock .session-status__announce[role="status"]'); return { height:document.querySelector('.workspace__scroll').getBoundingClientRect().height, scroll:document.querySelector('.workspace__scroll').scrollHeight, reserve:${reserve}, composer:dock.getBoundingClientRect().height, toggle:toggle.getBoundingClientRect().height, status:!!slot, hidden:body.getAttribute('aria-hidden')==='true', inert:body.inert, handle:handle.getBoundingClientRect().height, overflow:document.documentElement.scrollWidth>innerWidth }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), scroll: (decodeNumber)(record["scroll"]), reserve: (decodeNumber)(record["reserve"]), composer: (decodeNumber)(record["composer"]), toggle: (decodeNumber)(record["toggle"]), status: (decodeBoolean)(record["status"]), hidden: (decodeBoolean)(record["hidden"]), inert: (decodeBoolean)(record["inert"]), handle: (decodeNumber)(record["handle"]), overflow: (decodeBoolean)(record["overflow"]) } })
    expect(collapsed.toggle).toBeGreaterThanOrEqual(44)
    expect(collapsed.status).toBe(true)
    expect(collapsed.hidden).toBe(true)
    expect(collapsed.inert).toBe(true)
    expect(collapsed.handle).toBeLessThanOrEqual(52)
    expect(before.reserve).toBeGreaterThan(0)
    expect(collapsed.reserve).toBeLessThanOrEqual(before.reserve)
    expect(collapsed.composer).toBeLessThan(before.composer)
    expect(collapsed.height).toBeGreaterThanOrEqual(before.height)
    // Content height does not change on collapse: the scroller grows into the freed dock space, so
    // its scrollHeight is at least the previous scrollable extent and never below its own height.
    expect(collapsed.scroll - collapsed.reserve).toBeGreaterThanOrEqual(Math.max(before.scroll - before.reserve, collapsed.height - collapsed.reserve) - 1)
    expect(collapsed.overflow).toBe(false)
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('.composer--collapsed') !== null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.composer__body').inert`)).toBe(true)
    await page.evaluate(`document.querySelector('.composer__dock-toggle').click()`)
    await wait(page, `document.querySelector('.composer--collapsed') === null`)
    expect(await page.evaluate(`document.activeElement === document.querySelector('.composer__input')`)).toBe(true)
    await page.evaluate(`document.querySelector('.composer__dock-toggle').click()`)
    await wait(page, `document.querySelector('.composer--collapsed') !== null`)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
    await wait(page, `document.querySelector('.composer--collapsed') !== null`)
    await page.evaluate(`localStorage.removeItem('ycoding.remote.composer-collapsed')`)
    for (const width of [320, 390, 768, 1024, 1440]) {
      await page.setViewport(width, 900)
      expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
    }
  } finally { await page.evaluate(`localStorage.removeItem('ycoding.remote.composer-collapsed')`).catch(() => {}); await page.close() }

  for (const width of [390, 1440]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      if (width === 390) await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html`)
      await page.evaluate(`localStorage.setItem('ycoding.remote.composer-collapsed', 'true')`)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=permission-guardrail-hard-review-form-requests-${width}`)
      await wait(page, `document.querySelector('.request--permission') !== null`)
      expect(await page.evaluate(`document.querySelector('.composer--collapsed') === null && document.querySelector('.request--permission') !== null`)).toBe(true)
      expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
    } finally { await page.close() }
  }

  const palettePage = await browser!.openPage()
  try {
    await palettePage.setViewport(1440, 900)
    await palettePage.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440`)
    await wait(palettePage, `document.querySelector('.composer__dock-toggle') !== null`)
    await palettePage.evaluate(`document.querySelector('.composer__dock-toggle').click()`)
    await wait(palettePage, `document.querySelector('.composer--collapsed') !== null`)
    await palettePage.evaluate(`document.querySelector('.app-header__palette').click()`)
    await wait(palettePage, `document.querySelector('dialog.overlay--command-palette') !== null`)
    await type(palettePage, "#command-palette-input", "Set goal")
    await palettePage.pressKey("Enter", "Enter", 13)
    await wait(palettePage, `document.querySelector('.composer--collapsed') === null && document.activeElement === document.querySelector('.composer__input') && document.querySelector('.composer__input').value.startsWith('/goal ')`)
  } finally { await palettePage.evaluate(`localStorage.removeItem('ycoding.remote.composer-collapsed')`).catch(() => {}); await palettePage.close() }
}, 90_000)

for (const [width, height] of [[390, 844], [1440, 900]]) for (const theme of ["light", "dark"]) {
  test(`pending prompts, mutation toasts, and the active goal remain accessible at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      if (width === 390) await page.setCoarsePointer(true)
      await page.setReducedMotion(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}; window.composerSetPending('steer'); window.composerSetGoalStatus('active')`)
      await wait(page, `document.querySelector('.transcript-message__receipt .delivery-status')?.dataset.state === 'processing'`)
      expect(await page.evaluate(`document.querySelector('.transcript-message__receipt')?.getAttribute('aria-label')`)).toBe("Sent")
      expect(await page.evaluate(`document.querySelector('#session-companion-panel .session-status__active-goal')?.textContent?.trim()`)).toBe("Goal active · Finish task")
      await page.evaluate(`window.composerSetGoalStatus(null); window.composerSetGoalPending(true)`)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__announce[role="status"]')?.textContent?.trim()`)).toBe("Setting goal…")
      expect(await page.evaluate(`document.querySelector(${JSON.stringify(".session-status__goal-trigger .session-status__goal-progress .transcript-dot-trail")}) !== null && document.querySelector('.session-status__goal-trigger')?.getAttribute('aria-busy') === 'true'`)).toBe(true)
      await page.evaluate(`window.composerSetGoalPending(false)`)
      expect(await page.evaluate(`document.querySelector('.session-status__goal-progress') === null && document.querySelector('.session-status__goal-trigger')?.getAttribute('aria-busy') === null`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__announce[role="status"]')?.textContent ?? 'missing'`)).toBe("")
      await page.evaluate(`window.composerSetPending('queue'); window.composerSetMutation('sending')`)
      expect(await page.evaluate(`document.querySelector('.transcript-message__receipt .delivery-status')?.dataset.state`)).toBe("sending")
      expect(await page.evaluate(`document.querySelectorAll('.mutation-toast').length`)).toBe(0)
      await page.evaluate(`window.composerSetMutation('sent')`)
      expect(await page.evaluate(`document.querySelector('.transcript-message__receipt .delivery-status')?.dataset.state`)).toBe("queued")
      await wait(page, `document.querySelector('.transcript-message__send-error') === null`)
      expect(await page.evaluate(`document.querySelectorAll('.mutation-toast').length`)).toBe(0)
      for (const status of ["failed", "unknown"] as const) {
        await page.evaluate(`window.composerSetMutation(${JSON.stringify(status)})`)
        await wait(page, `document.querySelector('.mutation-toast')?.classList.contains('mutation-toast--${status}') === true`)
        expect(await page.evaluate(`document.querySelector('.mutation-toast')?.getAttribute('role')`)).toBe("alert")
        expect(await page.evaluate(`getComputedStyle(document.querySelector('.mutation-toast')).animationDuration`)).toBe("0s")
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
        await page.evaluate(`document.querySelector('.transcript-message__send-error button')?.click()`)
        expect(await page.evaluate(`window.composerRequests().at(-1)?.operation`)).toBe("retry")
        await page.evaluate(`document.querySelector('.mutation-toast button')?.click()`)
        await wait(page, `document.querySelector('.mutation-toast') === null`)
      }
    } finally { await page.close() }
  }, 30_000)
}

const activityState = `(() => document.querySelector('.transcript-activity')?.textContent.trim() ?? '')()`

test("transcript activity names progress and disappears at idle without entering the composer", async () => {
  for (const [width, height] of [[390, 844], [1440, 900]]) for (const theme of ["light", "dark"]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}; window.composerSetRetryPhase('countdown')`)
      for (const [phase, expected] of [["countdown", "Thinking"], ["retrying", "Thinking"], ["progress", "Writing"], ["next", "Thinking"], ["idle", ""], ["failed", "Provider error"]] as const) {
        await page.evaluate(`window.composerSetRetryPhase(${JSON.stringify(phase)})`)
        const matches = phase === "failed" ? `${activityState}.startsWith(${JSON.stringify(expected)})` : `${activityState} === ${JSON.stringify(expected)}`
        await wait(page, matches)
        expect(await page.evaluate(matches)).toBe(true)
        expect(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .session-status__slot, .mini-composer__mount .composer [role="status"]:not(.session-status__announce)').length`)).toBe(0)
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      }
    } finally { await page.close() }
  }
}, 30_000)

test("phone tool-running and waiting states keep the composer summary in Controls and put status in the transcript", async () => {
  for (const theme of ["light", "dark"]) for (const [status, expected] of [["tool", "Running Shell"], ["waiting", "Waiting for your decision"]] as const) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(390, 844)
      await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__mobile-trigger') !== null`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}; window.composerSetStatus(${JSON.stringify(status)})`)
      await settled(page)
      await page.evaluate(`document.querySelector('.composer-toolbar__more').click()`)
      const bounds = await page.evaluate(`(() => { const mount=document.querySelector('.mini-composer__mount'), panel=mount.querySelector('[aria-label="Composer controls"]'), activity=document.querySelector('.transcript .transcript-activity'); return { slots:mount.querySelectorAll('.session-status__slot').length, composerStatuses:mount.querySelectorAll('.composer [role="status"]:not(.session-status__announce)').length, controls:['.composer__mobile-trigger','.session-status__autonomous-trigger','.session-status__goal-trigger'].every(selector=>panel.querySelector(selector)?.checkVisibility({checkVisibilityCSS:true})), activityOutside:!!activity && !mount.contains(activity) }})()`)
      expect(bounds).toEqual({ slots: 0, composerStatuses: 0, controls: true, activityOutside: true })
      expect(await page.evaluate(activityState)).toBe(expected)
      await Bun.write(join(captures, `composer-tool-390-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
    } finally { await page.close() }
  }
}, 30_000)

test("phone activity shows the Session state in the transcript, never the autonomy level shown beside it", async () => {
  for (const [status, expected] of [["tool-auto", "Running Shell"], ["family-auto", "Thinking"]] as const) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(390, 844)
      await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await wait(page, `document.querySelector('.mini-composer__mount .session-status__autonomous-trigger') !== null`)
      await page.evaluate(`window.composerSetStatus(${JSON.stringify(status)})`)
      await wait(page, `${activityState} === ${JSON.stringify(expected)}`)
      const shown = await page.evaluate(`(() => ({ composerText: document.querySelector('.mini-composer__mount .composer__summary')?.textContent ?? '', trigger: document.querySelector('.mini-composer__mount .session-status__autonomous-trigger .session-status__autonomous-label')?.textContent ?? '' }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, composerText: (decodeString)(record["composerText"]), trigger: (decodeString)(record["trigger"]) } })
      expect(shown.trigger).toBe("Mixed")
      expect(shown.composerText).not.toMatch(/tool running|Running|working/i)
    } finally { await page.close() }
  }
}, 30_000)

for (const [width, height] of [[360, 780], [390, 844], [430, 932], [820, 1180]]) for (const theme of ["light", "dark"]) {
  test(`composer secondary controls remain reachable at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      if (width! <= 430) await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__row') !== null`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}; window.composerSetStatus('tool')`)
      await Bun.sleep(600)
      await page.evaluate(`const t = document.querySelector('.composer-toolbar__more:not([hidden])'); t?.focus(); t?.click()`)
      const layout = await page.evaluate(`(() => { const mount=document.querySelector('.mini-composer__mount'), button=mount.querySelector('.composer__mobile-trigger'), auto=mount.querySelector('.session-status__autonomous-trigger'), goal=mount.querySelector('.session-status__goal-trigger'), input=mount.querySelector('textarea').getBoundingClientRect(), bar=mount.querySelector('.composer-toolbar').getBoundingClientRect(), send=mount.querySelector('.mini-composer__send').getBoundingClientRect(), panel=mount.querySelector('[aria-label="Composer controls"]'), r=panel?.getBoundingClientRect(), visible=e=>e?.checkVisibility({checkVisibilityCSS:true}); return { phone:!!button, label:button?.textContent ?? '', separatePickers:[...mount.querySelectorAll('.composer__control-set .mini-picker,.composer__control-set .model-control')].some(visible), popover:!!r && r.bottom <= bar.top && r.left >= 0 && r.right <= innerWidth && [button,auto,goal].every(visible), actionsBelowDraft:bar.top >= input.bottom-1 && Math.abs(send.right-bar.right)<1, overflow:document.documentElement.scrollWidth>innerWidth }; })()`, decodeRecord)
      if (width! <= 430) {
        expect(layout["phone"]).toBe(true)
        expect(layout["label"]).toContain("GSD · GPT-6 Sol · High")
        expect(layout["separatePickers"]).toBe(false)
        expect(layout["popover"]).toBe(true)
      } else {
        expect(layout["phone"]).toBe(false)
        expect(layout["separatePickers"]).toBe(true)
      }
      expect(layout["actionsBelowDraft"]).toBe(true)
      expect(layout["overflow"]).toBe(false)
      await Bun.write(join(captures, `composer-selection-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
      if (width! <= 430) {
        await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.click()`)
        await wait(page, `document.querySelector('.composer__selection-sheet') !== null`)
        await frame(page, ".composer__selection-sheet")
        const sheet = await page.evaluate(`(() => { const dialog=document.querySelector('.composer__selection-sheet').closest('dialog'), rect=dialog.querySelector('.overlay__surface').getBoundingClientRect(); return { visible:rect.left >= 0 && rect.right <= innerWidth && rect.top >= 0 && rect.bottom <= innerHeight, modal:dialog.getAttribute('aria-modal'), targetHeight:document.querySelector('.composer__mobile-trigger').getBoundingClientRect().height, focused:document.activeElement?.getAttribute('aria-label') ?? '' }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, visible: (decodeBoolean)(record["visible"]), modal: (decodeString)(record["modal"]), targetHeight: (decodeNumber)(record["targetHeight"]), focused: (decodeString)(record["focused"]) } })
        expect(sheet.visible).toBe(true)
        expect(sheet.modal).toBe("true")
        expect(sheet.targetHeight).toBeGreaterThanOrEqual(44)
        expect(sheet.focused).toBe("Agent")
        await Bun.write(join(captures, `composer-selection-sheet-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement?.className`)).toBe("composer__mobile-trigger")
      }
    } finally { await page.close() }
  }, 90_000)
}

test("status stays out of a fixed-height composer and pending picks survive unrelated updates", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 620)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Agent"]') !== null`)
    await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Agent"]')?.click()`)
    await wait(page, `document.querySelector('.mini-picker__surface [role="option"]') !== null`)
    await page.evaluate(`[...document.querySelectorAll('.mini-picker__surface [role="option"]')].find(item => item.textContent.includes('architect'))?.click()`)
    await openComposerModelSettings(page)
    await wait(page, `document.querySelector('[role="slider"]') !== null`)
    await page.evaluate(`document.querySelector('[role="slider"]')?.focus()`)
    await page.pressKey("Home", "Home", 36)
    await page.evaluate(`document.querySelector('button[aria-label="Close Model settings"]').click()`)
    const idle = await page.evaluate(`document.querySelector('.mini-composer__mount .composer__row').getBoundingClientRect().height`, decodeNumber)
    expect(idle).toBeLessThanOrEqual(200)
    for (const status of ["running", "waiting", "goal", "goal-auto", "auto", "idle"]) {
      await page.evaluate(`window.composerSetStatus(${JSON.stringify(status)})`)
      const height = await page.evaluate(`document.querySelector('.mini-composer__mount .composer__row').getBoundingClientRect().height`)
      if (status === "idle") expect(height).toBe(idle)
      else expect(height).toBeLessThanOrEqual(idle + 1)
      expect(height).toBeGreaterThanOrEqual(idle)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Agent"]')?.textContent`)).toContain("architect")
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Model"]')?.textContent`)).toContain("Low")
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Agent"]')?.getAttribute('aria-description')`)).toBe("applies with your next send")
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Model"]')?.getAttribute('aria-description')`)).toBe("GPT-6 Sol; applies with your next send")
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .session-status') !== null`)).toBe(true)
    }
    await page.evaluate(`window.composerSetStatus('goal')`)
    await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__goal-trigger')?.click()`)
    expect(await page.evaluate(`document.querySelector('.session-status__goal-sheet')?.textContent`)).toContain("Finish task")
    await page.evaluate(`document.querySelector('.session-status__goal-sheet button')?.click()`)
    expect(await page.evaluate(`window.composerRequests().at(-1)?.operation`)).toBe("session.goal.stop")
  } finally { await page.close() }
}, 30_000)

const keys = {
  left: ["ArrowLeft", "ArrowLeft", 37], up: ["ArrowUp", "ArrowUp", 38], right: ["ArrowRight", "ArrowRight", 39], down: ["ArrowDown", "ArrowDown", 40],
  one: ["1", "Digit1", 49, "1"], two: ["2", "Digit2", 50, "2"], three: ["3", "Digit3", 51, "3"], tab: ["Tab", "Tab", 9],
} as const
const press = (page: { pressKey: (key: string, code: string, windowsVirtualKeyCode: number, text?: string) => Promise<void> }, key: (typeof keys)[keyof typeof keys]) => page.pressKey(key[0], key[1], key[2], key[3])

test("approval shortcuts update the three local modes once and cancel YOLO without a request", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1280, 844)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?ledger=1&view=chat&theme=light`)
    const composer = ".workspace__main .mini-composer__mount"
    const chip = `document.querySelector('${composer} .session-status__autonomous-trigger')`
    await wait(page, chip)
    const requests = `window.remoteMutationReport()`
    const run = async (command: string) => {
      await type(page, `${composer} textarea`, command)
      await page.evaluate(`document.querySelector('${composer} button[aria-label="Send prompt"]').click()`)
    }
    await run("/auto")
    await wait(page, `${chip}.textContent.trim() === 'Auto'`)
    await run("/yolo")
    const risk = `document.querySelector('dialog[open][aria-label="Enable YOLO"]')`
    await wait(page, risk)
    expect(await page.evaluate(`${risk}.textContent`)).toContain("catastrophic and destructive guardrails")
    await page.pressEscape()
    await wait(page, `!document.querySelector('dialog[aria-label="Enable YOLO"]')`)
    expect(await page.evaluate(`${requests}.length`)).toBe(1)
    expect(await page.evaluate(`document.querySelector('${composer} textarea').value`)).toBe("/yolo")
    await run("/yolo")
    await wait(page, risk)
    await page.evaluate(`[...${risk}.querySelectorAll('button')].find(button => button.textContent === 'Accept risk & enable YOLO').click()`)
    await wait(page, `${chip}.textContent.trim() === 'YOLO'`)
    await run("/always-ask")
    await wait(page, `${chip}.textContent.trim() === 'Always Ask'`)
    expect(await page.evaluate(requests)).toEqual(["auto", "yolo", "manual"].map((mode) => ({
      operation: "session.autonomy.set", input: { permissions: mode, guardrails: mode, answers: mode },
    })))
    expect(await page.evaluate(`document.querySelectorAll('${composer} .session-status__autonomous-trigger').length`)).toBe(1)
  } finally { await page.close() }
}, 30_000)

test("YOLO requires explicit risk acceptance and cancellation saves nothing", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount .session-status__autonomous-trigger') !== null`)
    await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__autonomous-trigger').click()`)
    await wait(page, `document.querySelector('dialog.overlay--autonomous[open]') !== null`)
    await page.evaluate(`document.querySelector('[aria-label="Next Permissions mode"]').click()`)
    await wait(page, `document.querySelector('dialog.overlay--autonomous [role="alert"]') !== null`)
    expect(await page.evaluate(`window.composerRequests().length`)).toBe(0)
    expect(await page.evaluate(`document.querySelector('dialog.overlay--autonomous [role="alert"]').textContent`)).toContain("catastrophic and destructive guardrails")
    await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Cancel').click()`)
    expect(await page.evaluate(`window.composerRequests().length`)).toBe(0)
    await page.evaluate(`document.querySelector('[aria-label="Set all to YOLO"]').click()`)
    await page.pressEscape()
    await wait(page, `document.querySelector('dialog.overlay--autonomous') === null`)
    expect(await page.evaluate(`window.composerRequests().length`)).toBe(0)
    await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__autonomous-trigger').click()`)
    await wait(page, `document.querySelector('[aria-label="Set all to YOLO"]') !== null`)
    await page.evaluate(`document.querySelector('[aria-label="Set all to YOLO"]').click()`)
    await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Accept risk & enable YOLO').click()`)
    await wait(page, `window.composerRequests().length === 1`)
    expect(await page.evaluate(`window.composerRequests()[0]`)).toEqual({ operation: "session.autonomy.set", input: { permissions: "yolo", guardrails: "yolo", answers: "yolo" } })
    await wait(page, `document.querySelector('[aria-label="Set all to YOLO"]') !== null`)
    await page.evaluate(`document.querySelector('[aria-label="Set all to YOLO"]').click()`)
    await wait(page, `window.composerRequests().length === 2`)
    expect(await page.evaluate(`document.querySelector('dialog.overlay--autonomous [role="alert"]')`)).toBeNull()
    await page.evaluate(`document.querySelector('[aria-label="Next Permissions mode"]').click()`)
    await wait(page, `window.composerRequests().length === 3`)
    expect(await page.evaluate(`window.composerRequests().at(-1)`)).toEqual({ operation: "session.autonomy.set", input: { permissions: "auto" } })
    expect(await page.evaluate(`document.querySelector('dialog.overlay--autonomous [role="alert"]')`)).toBeNull()
  } finally { await page.close() }
}, 30_000)

test("the Autonomous dialog saves a row's own mode as the new-Session default, confirms YOLO first, and resets to Manual", async () => {
  const page = await browser!.openPage()
  const click = (label: string) => page.evaluate(`document.querySelector('dialog.overlay--autonomous [aria-label="${label}"]').click()`)
  const defaultRequests = () => page.evaluate(`window.composerDefaultRequests()`)
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount .session-status__autonomous-trigger') !== null`)
    await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__autonomous-trigger').click()`)
    await wait(page, `document.querySelectorAll('dialog.overlay--autonomous .autonomous__source').length === 3`)
    await page.evaluate(`document.querySelector('#autonomous-row-guardrails').click()`)
    await click("Previous Guardrails mode")
    await wait(page, `window.composerRequests().length === 1`)
    await wait(page, `document.querySelector('[aria-label="Save as default for Guardrails"]:not([disabled])') !== null`)
    await click("Save as default for Guardrails")
    await wait(page, `document.querySelector('#autonomous-row-guardrails').textContent.includes('Default for new Sessions: Auto')`)
    expect(await defaultRequests()).toEqual([{ guardrails: "auto" }])
    expect(await page.evaluate(`document.querySelector('#autonomous-row-guardrails .autonomous__value').textContent`)).toBe("Auto")
    await page.evaluate(`document.querySelector('#autonomous-row-answers').click()`)
    await click("Next Answers mode")
    await wait(page, `document.querySelector('dialog.overlay--autonomous [role="alert"]') !== null`)
    await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Accept risk & enable YOLO').click()`)
    await wait(page, `document.querySelector('[aria-label="Save as default for Answers"]:not([disabled])') !== null`)
    await click("Save as default for Answers")
    await wait(page, `document.querySelector('dialog.overlay--autonomous [role="alert"]') !== null`)
    expect(await page.evaluate(`document.querySelector('dialog.overlay--autonomous [role="alert"]').textContent`)).toContain("catastrophic and destructive guardrails")
    expect(await defaultRequests()).toHaveLength(1)
    await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Cancel').click()`)
    expect(await defaultRequests()).toHaveLength(1)
    await wait(page, `document.querySelector('[aria-label="Save as default for Answers"]:not([disabled])') !== null`)
    await click("Save as default for Answers")
    await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Accept risk & save YOLO default').click()`)
    await wait(page, `window.composerDefaultRequests().length === 2`)
    expect(await defaultRequests()).toEqual([{ guardrails: "auto" }, { answers: "yolo", acceptYolo: true }])
    await wait(page, `document.querySelector('#autonomous-row-answers').textContent.includes('Default for new Sessions: YOLO')`)
    await page.evaluate(`document.querySelector('#autonomous-row-guardrails').click()`)
    await click("Reset default for Guardrails")
    await wait(page, `window.composerDefaultRequests().length === 3`)
    expect((await defaultRequests() as unknown[]).at(-1)).toEqual({ guardrails: "manual" })
    await wait(page, `document.querySelector('#autonomous-row-guardrails').textContent.includes('Default for new Sessions: Manual')`)
    expect(await page.evaluate(`document.querySelector('dialog.overlay--autonomous [role="alert"]')`)).toBeNull()
  } finally { await page.close() }
}, 45_000)

test("the defer command toggles reported Session state through the connector", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none`)
    const composer = ".workspace__main .mini-composer__mount"
    await wait(page, `document.querySelector('${composer} .session-status__autonomous-trigger') !== null`)
    for (const [index, defer] of [true, false].entries()) {
      await type(page, `${composer} textarea`, "/defer")
      await page.evaluate(`document.querySelector('${composer} button[aria-label="Send prompt"]').click()`)
      await wait(page, `window.remoteMutationReport().filter(item => item.operation === 'session.autonomy.set').length === ${index + 1}`)
      expect(await page.evaluate(`window.remoteMutationReport().filter(item => item.operation === 'session.autonomy.set').at(-1)`)).toEqual({ operation: "session.autonomy.set", input: { defer } })
      await wait(page, `document.querySelector('${composer} textarea').value === ''`)
    }
  } finally { await page.close() }
}, 30_000)

test("the Autonomous dialog cycles one category, sets all three, contains focus, and returns it at desktop and phone widths", async () => {
  for (const [width, height] of [[1440, 900], [390, 844]]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      const trigger = `document.querySelector('.mini-composer__mount .session-status__autonomous-trigger')`
      await wait(page, `${trigger} !== null`)
      const overflow = `document.querySelector('.mini-composer__mount .composer-toolbar__more:not([hidden])')`
      if (width === 390) await wait(page, `${overflow} !== null`)
      await page.evaluate(`if (${overflow}?.getAttribute('aria-expanded') === 'false') ${overflow}.click()`)
      await wait(page, `!${trigger}.closest('[inert]') && getComputedStyle(${trigger}).visibility === 'visible'`)
      if (width === 390) expect(await page.evaluate(`[${trigger}, document.querySelector('.mini-composer__mount .session-status__goal-trigger')].every(button => { const rect=button.getBoundingClientRect(); return rect.width>=44 && rect.height>=44 })`)).toBe(true)
      expect(await page.evaluate(`${trigger}.getAttribute('aria-label')`)).toBe("Approval: Always Ask")
      const label = `${trigger}.querySelector('.session-status__autonomous-label')`
      await wait(page, `${label}?.getBoundingClientRect().width > 0`)
      expect(await page.evaluate(`${label}.textContent`)).toBe("Always Ask")
      expect(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .session-status__mode').length`)).toBe(0)
      const lastRequest = () => page.evaluate(`window.composerRequests().at(-1)`)
      const value = (category: string) => `document.querySelector('#autonomous-row-${category} .autonomous__value')?.textContent`

      await page.evaluate(`${trigger}.focus(); ${trigger}.click()`)
      await wait(page, `document.querySelector('dialog.overlay--autonomous[open]') !== null`)
      await page.evaluate(`Promise.all(document.querySelector('dialog.overlay--autonomous').getAnimations({ subtree: true }).map(animation => animation.finished))`)
      await Bun.write(join(captures, `composer-autonomous-${width}.png`), Buffer.from(await page.screenshot(), "base64"))
      expect(await page.evaluate(`document.querySelector('dialog.overlay--autonomous').getAttribute('aria-label')`)).toBe("Autonomous")
      expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label')`)).toBe("Autonomous settings")
      expect(await page.evaluate(`[...document.querySelectorAll('.autonomous__row .autonomous__title')].map(item => item.textContent)`)).toEqual(["Permissions", "Guardrails", "Answers"])
      expect(await page.evaluate(`['permissions','guardrails','answers'].map(category => document.querySelector('#autonomous-row-' + category + ' .autonomous__value')?.textContent)`)).toEqual(["Manual", "Manual", "Manual"])
      expect(await page.evaluate(`document.querySelector('.autonomous__note').textContent`)).toContain("YOLO bypasses blockers")
      expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth && (() => { const rect=document.querySelector('dialog.overlay--autonomous .overlay__surface').getBoundingClientRect(); return rect.left>=0 && rect.right<=innerWidth && rect.top>=0 && rect.bottom<=innerHeight })()`)).toBe(true)

      await press(page, keys.right)
      await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Accept risk & enable YOLO').click()`)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { permissions: "yolo" } })
      await wait(page, `${value("permissions")} === 'YOLO'`)
      await press(page, keys.down)
      await wait(page, `document.querySelector('#autonomous-row-guardrails').getAttribute('aria-selected') === 'true'`)
      await press(page, keys.left)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { guardrails: "auto" } })
      await wait(page, `${value("guardrails")} === 'Auto'`)
      await press(page, keys.down)
      await press(page, keys.down)
      await press(page, keys.right)
      await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Accept risk & enable YOLO').click()`)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { answers: "yolo" } })
      await wait(page, `${value("answers")} === 'YOLO'`)
      await press(page, keys.up)
      await press(page, keys.up)
      await press(page, keys.left)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { permissions: "manual" } })
      expect(await page.evaluate(`window.composerRequests().length`)).toBe(4)
      expect(await page.evaluate(`${trigger}.getAttribute('aria-label')`)).toBe("Approval: Mixed · Permissions Manual, Guardrails Auto, Answers YOLO")
      expect(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .session-status__mode').length`)).toBe(0)

      await press(page, keys.three)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { permissions: "auto", guardrails: "auto", answers: "auto" } })
      await wait(page, `['permissions','guardrails','answers'].every(category => document.querySelector('#autonomous-row-' + category + ' .autonomous__value')?.textContent === 'Auto')`)
      expect(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .session-status__mode').length`)).toBe(0)
      expect(await page.evaluate(`${trigger}.getAttribute('aria-label')`)).toBe("Approval: Auto")
      await press(page, keys.two)
      await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Accept risk & enable YOLO').click()`)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { permissions: "yolo", guardrails: "yolo", answers: "yolo" } })
      await press(page, keys.one)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { permissions: "manual", guardrails: "manual", answers: "manual" } })
      await wait(page, `document.querySelector('.autonomous [role="status"]')?.textContent === "This Session's categories set to Manual"`)
      expect(await page.evaluate(`window.composerRequests().length`)).toBe(7)

      await page.evaluate(`document.querySelector('#autonomous-row-answers').click()`)
      await page.evaluate(`document.querySelector('[aria-label="Next Answers mode"]').click()`)
      await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Accept risk & enable YOLO').click()`)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { answers: "yolo" } })
      await page.evaluate(`document.querySelector('[aria-label="Set all to Auto"]').click()`)
      expect(await lastRequest()).toEqual({ operation: "session.autonomy.set", input: { permissions: "auto", guardrails: "auto", answers: "auto" } })

      const inside = `document.querySelector('dialog.overlay--autonomous').contains(document.activeElement)`
      for (let step = 0; step < 8; step += 1) {
        await press(page, keys.tab)
        expect(await page.evaluate(inside)).toBe(true)
      }
      await page.pressEscape()
      await wait(page, `document.querySelector('dialog.overlay--autonomous') === null`)
      expect(await page.evaluate(`document.activeElement === ${trigger}`)).toBe(true)
      expect(await page.evaluate(`window.composerRequests().every(item => item.operation === 'session.autonomy.set') && window.composerRequests().length === 9`)).toBe(true)

      const goalSurface = width === 390 ? "dialog.overlay--confirm .overlay__surface" : ".session-status__goal-popover"
      await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__goal-trigger')?.click()`)
      await wait(page, `document.querySelector('${goalPanel(width!)} input[aria-label="Goal"]') !== null`)
      await settled(page)
      expect(await page.evaluate(`(() => { const rect=document.querySelector('${goalSurface}').getBoundingClientRect(); return rect.left>=0 && rect.right<=innerWidth && rect.top>=0 && rect.bottom<=innerHeight })()`)).toBe(true)
      await type(page, `${goalPanel(width!)} input[aria-label='Goal']`, "Ship the next release")
      await page.evaluate(`document.querySelector('${goalPanel(width!)} button')?.click()`)
      expect(await lastRequest()).toEqual({ operation: "session.goal.set", input: { goal: "Ship the next release" } })
      if (width === 390) await wait(page, `document.querySelector('dialog.overlay--confirm') === null`)
      await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__goal-trigger')?.click()`)
      expect(await page.evaluate(`document.querySelector('${goalPanel(width!)}')?.textContent`)).toContain("Ship the next release")
      await page.evaluate(`document.querySelector('${goalPanel(width!)} button')?.click()`)
      expect(await lastRequest()).toEqual({ operation: "session.goal.stop", input: { goal: null } })
      expect(await page.evaluate(`document.documentElement.scrollWidth<=innerWidth`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("the Autonomous dialog shows inherited authority with its source and never reads Manual for it", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    const trigger = `document.querySelector('.mini-composer__mount .session-status__autonomous-trigger')`
    await wait(page, `${trigger} !== null`)
    await page.evaluate(`window.composerSetModes({ permissions: 'manual', guardrails: 'manual', answers: 'manual' }, { permissions: 'ses_parent', answers: 'ses_root' }, { permissions: 'auto', guardrails: 'manual', answers: 'yolo' })`)
    await wait(page, `${trigger}.getAttribute('aria-label') === 'Approval: Mixed · Permissions Auto, Guardrails Manual, Answers YOLO'`)
    await page.evaluate(`${trigger}.click()`)
    await wait(page, `document.querySelector('dialog.overlay--autonomous[open]') !== null`)
    const rows = await page.evaluate(`[...document.querySelectorAll('.autonomous__row')].map(row => row.getAttribute('aria-label') + '|' + row.querySelector('.autonomous__value').textContent + '|' + [...row.querySelectorAll('.autonomous__source')].map(item => item.textContent).join(';'))`)
    expect(rows).toEqual([
      "Permissions: Auto, inherited from ses_parent, default Manual|Auto|Inherited from ses_parent;This Session: Manual;Default for new Sessions: Manual",
      "Guardrails: Manual, default Manual|Manual|Default for new Sessions: Manual",
      "Answers: YOLO, inherited from ses_root, default Manual|YOLO|Inherited from ses_root;This Session: Manual;Default for new Sessions: Manual",
    ])
    await press(page, keys.one)
    await wait(page, `document.querySelector('.autonomous [role="status"]')?.textContent === "This Session's categories set to Manual; in effect Permissions Auto (inherited from ses_parent), Answers YOLO (inherited from ses_root)"`)
    expect(await page.evaluate(`[...document.querySelectorAll('.autonomous__value')].map(item => item.textContent)`)).toEqual(["Auto", "Manual", "YOLO"])
  } finally { await page.close() }
}, 30_000)

test("the Autonomous dialog locks while a change is sending, keeps a failed or unknown change visible, and locks offline", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    const trigger = `document.querySelector('.mini-composer__mount .session-status__autonomous-trigger')`
    await wait(page, `${trigger} !== null`)
    await page.evaluate(`${trigger}.click()`)
    await wait(page, `document.querySelector('dialog.overlay--autonomous[open]') !== null`)
    const locked = `[...document.querySelectorAll('dialog.overlay--autonomous .autonomous button')].filter(button => !button.closest('.autonomous__defaults')).every(button => button.disabled)`
    const unlocked = `[...document.querySelectorAll('dialog.overlay--autonomous .autonomous button')].filter(button => !button.closest('.autonomous__defaults')).every(button => !button.disabled)`
    expect(await page.evaluate(unlocked)).toBe(true)
    await page.evaluate(`window.composerSetAutonomyMutation('sending')`)
    await wait(page, `document.querySelector('.autonomous').getAttribute('aria-busy') === 'true'`)
    expect(await page.evaluate(locked)).toBe(true)
    await press(page, keys.three)
    expect(await page.evaluate(`window.composerRequests().length`)).toBe(0)
    await page.evaluate(`window.composerSetAutonomyMutation('unknown')`)
    await wait(page, `document.querySelector('.autonomous [role="alert"]')?.textContent === 'Outcome unknown: Request timed out. Retry only if you want to send it again.'`)
    expect(await page.evaluate(unlocked)).toBe(true)
    await page.evaluate(`window.composerSetAutonomyMutation('failed')`)
    await wait(page, `document.querySelector('.autonomous [role="alert"]')?.textContent === 'Denied by policy'`)
    expect(await page.evaluate(`window.composerRequests().length`)).toBe(0)
    await page.evaluate(`window.composerPredictionTransport(false)`)
    await wait(page, `document.querySelector('.autonomous__offline') !== null`)
    expect(await page.evaluate(locked)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.autonomous__offline').textContent`)).toBe("Reconnect to change autonomy.")
  } finally { await page.close() }
}, 30_000)

test("the Autonomous dialog closes when the Session changes", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount .session-status__autonomous-trigger') !== null`)
    await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__autonomous-trigger').click()`)
    await wait(page, `document.querySelector('dialog.overlay--autonomous[open]') !== null`)
    await page.evaluate(`window.composerSwitchSession()`)
    await wait(page, `document.querySelector('dialog.overlay--autonomous') === null`)
  } finally { await page.close() }
}, 30_000)

for (const [width, height] of [[390, 844], [1440, 900]]) for (const theme of ["light", "dark"]) {
  test(`Goal is visibly off after completion and other terminal states at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await wait(page, `document.querySelector('.mini-composer__mount .session-status__goal-trigger') !== null`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}; window.composerSetGoalStatus('active')`)
      await Bun.sleep(600)
      const settle = () => page.evaluate(`Promise.all(document.querySelector('.mini-composer__mount .session-status__goal-trigger').getAnimations().map(animation => animation.finished.catch(() => {})))`)
      const measure = async () => { await settle(); return page.evaluate(`(() => { const button=document.querySelector('.mini-composer__mount .session-status__goal-trigger'), autonomous=document.querySelector('.mini-composer__mount .session-status__autonomous-trigger'), style=getComputedStyle(button), rect=button.getBoundingClientRect(), walker=document.createTreeWalker(button, NodeFilter.SHOW_TEXT), glyphs=[]; for (let node=walker.nextNode(); node; node=walker.nextNode()) { if (!node.textContent.trim() || getComputedStyle(node.parentElement).visibility === 'hidden') continue; const range=document.createRange(); range.selectNodeContents(node); glyphs.push(range.getBoundingClientRect()) } const left=Math.min(...glyphs.map(box => box.left)), right=Math.max(...glyphs.map(box => box.right)); return { name:button.getAttribute('aria-label'), color:style.color, background:style.backgroundColor, autonomousBackground:getComputedStyle(autonomous).backgroundColor, count:button.querySelector('.session-status__goal-count') !== null, asymmetry:Math.abs((left - rect.left) - (rect.right - right)), height:rect.height, left:rect.left } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, name: (decodeNullable(decodeString))(record["name"]), color: (decodeString)(record["color"]), background: (decodeString)(record["background"]), autonomousBackground: (decodeString)(record["autonomousBackground"]), count: (decodeBoolean)(record["count"]), asymmetry: (decodeNumber)(record["asymmetry"]), height: (decodeNumber)(record["height"]), left: (decodeNumber)(record["left"]) } }) }
      const active = await measure()
      expect(active.name).toBe("Goal active")
      expect(await page.evaluate(`document.querySelector('#session-companion-panel .session-status__active-goal')?.textContent?.trim()`)).toBe("Goal active · Finish task")
      expect(active.count).toBe(true)
      expect(active.asymmetry).toBeLessThanOrEqual(1)
      expect(active.background).toBe(active.autonomousBackground)
      await Bun.write(join(captures, `composer-goal-active-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
      for (const status of ["completed", "stopped", "exhausted", null] as const) {
        await page.evaluate(`window.composerSetGoalStatus(${JSON.stringify(status)})`)
        const off = await measure()
        expect(off.name).toBe("Goal off")
        expect(await page.evaluate(`document.querySelector('#session-companion-panel .session-status__active-goal') === null`)).toBe(true)
        expect(off.background).toBe(off.autonomousBackground)
        expect(off.color).not.toBe(active.color)
        expect(off.count).toBe(false)
        expect(off.asymmetry).toBeLessThanOrEqual(1)
        expect(Math.abs(off.height - active.height)).toBeLessThanOrEqual(1)
        expect(Math.abs(off.left - active.left)).toBeLessThanOrEqual(1)
        if (status !== "completed") continue
        await Bun.write(join(captures, `composer-goal-off-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
        await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__goal-trigger')?.click()`)
        expect(await page.evaluate(`document.querySelector('${goalPanel(width!)} input[aria-label="Goal"]') !== null`)).toBe(true)
        await page.pressEscape()
      }
    } finally { await page.close() }
  }, 30_000)
}

test("managed subagents keep a read-only context bar without autonomy actions", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&session_id=ses_child&device_id=dev_studio`)
    await wait(page, `document.querySelector('.subagent-bar') !== null`)
    expect(await page.evaluate(`document.querySelector('.subagent-bar .session-status__autonomous-trigger,.subagent-bar .session-status__goal-trigger') === null && [...document.querySelectorAll('.workspace__main .composer')].every((element) => element.getClientRects().length === 0 || element.closest('[inert]') !== null)`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("a Session switch closes its autonomy picker without carrying a goal draft to another Session", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount .session-status__goal-trigger') !== null`)
    await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__goal-trigger')?.click()`)
    await type(page, ".session-status__goal-popover input[aria-label='Goal']", "Only for first Session")
    await page.evaluate(`window.composerSwitchSession()`)
    expect(await page.evaluate(`document.querySelector('.session-status__goal-popover') === null`)).toBe(true)
    expect(await page.evaluate(`window.composerRequests().every(item => item.operation !== 'session.goal.set')`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("unreported Session autonomy shows Unknown without offering a write", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount .session-status__autonomous-trigger') !== null`)
    await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__autonomous-trigger')?.click(); window.composerClearAutonomy()`)
    await wait(page, `document.querySelector('dialog.overlay--autonomous') === null`)
    expect(await page.evaluate(`(() => { const chip = document.querySelector('.mini-composer__mount .session-status__autonomous-trigger'); return { text: chip?.textContent, disabled: chip?.disabled, dialog: chip?.hasAttribute('aria-haspopup') }; })()`)).toEqual({ text: "Unknown", disabled: true, dialog: false })
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .session-status__goal-trigger,.session-status__popover,dialog.overlay--autonomous') === null`)).toBe(true)
    expect(await page.evaluate(`window.composerRequests()`)).toEqual([])
  } finally { await page.close() }
}, 30_000)

for (const width of [1440, 390]) for (const theme of ["light", "dark"]) {
  test(`defer and keep-awake commands show companion autonomy without sending prompts at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      const composer = ".workspace__main .mini-composer__mount"
      await wait(page, `document.querySelector('${composer} .session-status__autonomous-trigger')?.getAttribute('aria-label') === 'Approval: Mixed · Permissions Auto, Guardrails Auto, Answers Manual'`)
      const openCompanion = async () => { await page.evaluate(`document.querySelector('.companion-context-trigger').click()`); await wait(page, `document.querySelector('#session-companion-panel .session-status--metadata') !== null`) }
      const closeCompanion = async () => { await page.evaluate(`document.querySelector(${JSON.stringify(width === 390 ? ".companion__back" : '[aria-label="Close Session companion"]')}).click()`); await wait(page, `document.querySelector('#session-companion-panel') === null || document.querySelector('#session-companion-panel').getAttribute('aria-hidden') === 'true'`) }
      await openCompanion()
      expect(await page.evaluate(`document.querySelectorAll('#session-companion-panel .session-status__mode[data-mode="defer"]').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelectorAll('#session-companion-panel .session-status__mode').length`)).toBe(0)
      await closeCompanion()
      await type(page, `${composer} textarea`, "/def")
      await wait(page, `[...document.querySelectorAll('${composer} [role="option"]')].some(option => option.textContent.includes('/defer'))`)
      const modes = () => page.evaluate(`[...document.querySelectorAll('#session-companion-panel .session-status__mode[data-mode="defer"]')].map(chip => ({ label: chip.dataset.tooltip, tone: [...chip.classList].find(name => name.startsWith('session-status__mode--')) ?? '' }))`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, label: (decodeString)(record["label"]), tone: (decodeString)(record["tone"]) } }))
      const run = async (command: string, operation: string, input: Record<string, unknown>) => {
        const before = await page.evaluate(`window.remoteMutationReport().length`, decodeNumber)
        await type(page, `${composer} textarea`, command)
        await page.evaluate(`document.querySelector('${composer} button[aria-label="Send prompt"]')?.click()`)
        try {
          await wait(page, `window.remoteMutationReport().length > ${before}`)
        } catch (error) {
          throw new Error(`${command}: ${JSON.stringify(await page.evaluate(`({ field: document.querySelector('${composer} textarea')?.value, composer: document.querySelector('${composer}')?.innerText, alerts: [...document.querySelectorAll('[role="alert"]')].map(item => item.textContent) })`))}`, { cause: error })
        }
        expect(await page.evaluate(`window.remoteMutationReport().at(-1)`)).toEqual({ operation, input })
        await wait(page, `document.querySelector('${composer} textarea')?.value === ''`)
      }
      await run("/defer", "session.autonomy.set", { defer: true })
      await openCompanion()
      await wait(page, `document.querySelectorAll('#session-companion-panel .session-status__mode[data-mode="defer"]').length === 1`)
      expect(await modes()).toEqual([{ label: "deferred", tone: "session-status__mode--on" }])
      const metadata = await page.evaluate(`(() => { const panel=document.querySelector('#session-companion-panel'), bounds=panel.getBoundingClientRect(), chips=[...panel.querySelectorAll('.session-status__mode')]; return { modes: chips.map(chip => chip.dataset.mode), words: chips.map(chip => chip.textContent.trim()), readable: chips.every(chip => { const range=document.createRange(); range.selectNodeContents(chip.querySelector('.session-status__mode-full')); const text=range.getBoundingClientRect(), box=chip.getBoundingClientRect(); return text.width>0 && text.left>=box.left-0.5 && text.right<=box.right+0.5 }), contained: chips.every(chip => { const box=chip.getBoundingClientRect(); return box.left>=bounds.left && box.right<=bounds.right }), outside: !!document.querySelector('${composer} .session-status__mode') || document.documentElement.scrollWidth>innerWidth }; })()`)
      expect(metadata).toEqual({ modes: ["defer"], words: ["deferred"], readable: true, contained: true, outside: false })
      await Bun.write(join(captures, `composer-asleep-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
      await closeCompanion()
      await run("/keep-awake", "keepAwake.set", { enabled: true })
      await run("/defer", "session.autonomy.set", { defer: false })
      await openCompanion()
      await wait(page, `document.querySelectorAll('#session-companion-panel .session-status__mode[data-mode="defer"]').length === 0`)
      expect(await modes()).toEqual([])
      await closeCompanion()
      await type(page, `${composer} textarea`, "/defer now")
      await page.evaluate(`document.querySelector('${composer} button[aria-label="Send prompt"]')?.click()`)
      await wait(page, `document.querySelector('${composer}')?.textContent?.includes('Use /defer without arguments.') === true`)
      expect(await page.evaluate(`window.remoteMutationReport().every(item => item.operation !== 'session.prompt')`)).toBe(true)
      await type(page, `${composer} textarea`, "/yolo")
      await page.evaluate(`document.querySelector('${composer} button[aria-label="Send prompt"]')?.click()`)
      await wait(page, `document.querySelector('dialog[open][aria-label="Enable YOLO"]') !== null`)
      await page.evaluate(`[...document.querySelectorAll('dialog.overlay--autonomous button')].find(button => button.textContent === 'Accept risk & enable YOLO').click()`)
      await wait(page, `document.querySelector('${composer} .session-status__autonomous-trigger .session-status__autonomous-label')?.textContent === 'YOLO'`)
      expect(await page.evaluate(`window.remoteMutationReport().filter(item => item.operation === 'session.autonomy.set').at(-1)`)).toEqual({ operation: "session.autonomy.set", input: { permissions: "yolo", guardrails: "yolo", answers: "yolo" } })
      expect(await page.evaluate(`window.remoteMutationReport().every(item => item.operation !== 'session.prompt')`)).toBe(true)
    } finally { await page.close() }
  }, 120_000)
}
test("the companion reports when a deferred machine may sleep", async () => {
  const held = await browser!.openPage()
  try {
    await held.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&deferred=1&deferHold=failed`)
    await wait(held, `document.querySelector('.companion-context-trigger') !== null`)
    await held.evaluate(`document.querySelector('.companion-context-trigger').click()`)
    await wait(held, `document.querySelector('#session-companion-panel .session-status__mode[data-mode="defer"]')?.dataset.tooltip === 'deferred · machine may sleep'`)
    expect(await held.evaluate(`document.querySelector('#session-companion-panel .session-status__mode[data-mode="defer"]')?.className`)).toContain("session-status__mode--attention")
    expect(await held.evaluate(`window.remoteOperationReport().operations['keepAwake.get'] ?? 0`)).toBeGreaterThanOrEqual(1)
  } finally { await held.close() }
}, 120_000)

test("Conversation autonomy controls issue Session-scoped relay operations", async () => {
  for (const width of [1440, 390]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
      await wait(page, `document.querySelector('.workspace__main .session-status__autonomous-trigger') !== null`)
      await page.evaluate(`document.querySelector('.workspace__main .session-status__autonomous-trigger')?.click()`)
      await wait(page, `document.querySelector('dialog.overlay--autonomous[open]') !== null`)
      await press(page, keys.right)
      await wait(page, `window.remoteMutationReport().some(item => item.operation === 'session.autonomy.set')`)
      expect(await page.evaluate(`window.remoteMutationReport().find(item => item.operation === 'session.autonomy.set')`)).toEqual({ operation: "session.autonomy.set", input: { permissions: "manual" } })
      await wait(page, `document.querySelector('#autonomous-row-permissions .autonomous__value')?.textContent === 'Manual'`)
      await press(page, keys.three)
      await wait(page, `window.remoteMutationReport().some(item => item.operation === 'session.autonomy.set' && Object.keys(item.input).length === 3)`)
      await wait(page, `['permissions','guardrails','answers'].every(category => document.querySelector('#autonomous-row-' + category + ' .autonomous__value')?.textContent === 'Auto')`)
      await page.pressEscape()
      await wait(page, `document.querySelector('dialog.overlay--autonomous') === null`)
      await page.evaluate(`document.querySelector('.workspace__main .session-status__goal-trigger')?.click()`)
      await wait(page, `document.querySelector('${goalPanel(width)} input[aria-label="Goal"]') !== null`)
      await type(page, `${goalPanel(width)} input[aria-label='Goal']`, "Ship a reliable Session")
      await page.evaluate(`document.querySelector('${goalPanel(width)} button')?.click()`)
      await wait(page, `(window.remoteOperationReport().operations['session.goal.set'] ?? 0) === 1`)
    } finally { await page.close() }

    const active = await browser!.openPage()
    try {
      await active.setViewport(width, 844)
      await active.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=autonomy-goal-notification-settings-${width === 390 ? 390 : 1440}`)
      await wait(active, `document.querySelector('a[href^="/remote/session?"]') !== null`)
      await active.evaluate(`document.querySelector('a[href^="/remote/session?"]')?.click()`)
      await wait(active, `document.querySelector('.workspace__main .session-status__goal-trigger')?.textContent?.includes('Goal') === true`)
      await active.evaluate(`document.querySelector('.workspace__main .session-status__goal-trigger')?.click()`)
      await wait(active, `document.querySelector('${goalPanel(width)} button')?.textContent === 'Stop goal'`)
      await active.evaluate(`document.querySelector('${goalPanel(width)} button')?.click()`)
      await wait(active, `(window.remoteOperationReport().operations['session.goal.stop'] ?? 0) === 1`)
    } finally { await active.close() }
  }
}, 45_000)

test("new-session heading, repository picker and refresh action remain visible", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.new-session-composer h2') !== null`)
    expect(await page.evaluate(`document.querySelector('.new-session-composer__brand')`)).toBeNull()
    expect(await page.evaluate(`document.querySelector('.new-session-composer h2').innerText`)).toBe("Start with a conversation.")
    expect(await page.evaluate(`document.querySelector('.new-session-composer h2').getBoundingClientRect().height > 0`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="Repository"]') !== null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="Refresh repositories"] svg') !== null`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("full skill list scrolls to the last skill without unrelated updates snapping it back", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
    await type(page, ".mini-composer__mount textarea", "$")
    await wait(page, `document.querySelectorAll('.mini-composer__mount [role="option"]').length === 66`)
    await page.evaluate(`(() => { const list = document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]'); list.scrollTop = list.scrollHeight; })()`)
    const before = await page.evaluate(`document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]').scrollTop`)
    expect(before).toBeGreaterThan(0)
    await page.evaluate(`window.composerSetStatus('running')`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]').scrollTop`)).toBe(before)
    expect(await page.evaluate(`(() => { const list = document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]'); const last = [...list.querySelectorAll('[role="option"]')].at(-1); return last?.textContent?.includes('skill-62') && last.getBoundingClientRect().bottom <= list.getBoundingClientRect().bottom })()`)).toBe(true)
    await page.evaluate(`document.querySelector('.mini-composer__mount [role="option"]:last-of-type')?.click()`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount textarea')?.value`)).toBe("$skill-62 ")
  } finally { await page.close() }
}, 30_000)

test("model effort supports keyboard and pointer choices and a separate clear action", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Model"]') !== null`)
    await openComposerModelSettings(page)
    await wait(page, `document.querySelector('[role="slider"]') !== null`)
    await page.evaluate(`document.querySelector('[role="slider"]')?.focus()`)
    await page.pressKey("Home", "Home", 36)
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("Low")
    await page.evaluate(`(() => { const slider = document.querySelector('[role="slider"]'); const rect = slider.getBoundingClientRect(); slider.setPointerCapture=()=>{}; slider.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, pointerId: 1, clientX: rect.right - 1, clientY: rect.top + 4 })); slider.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, pointerId: 1, clientX: rect.right - 1, clientY: rect.top + 4 })); })()`)
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("High")
    await page.evaluate(`document.querySelector('button[aria-label="Clear reasoning effort override"]')?.click()`)
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("No effort override")
  } finally { await page.close() }
}, 30_000)

test("lightning toggles paired fast models, preserves available effort, and keeps unsupported models selectable", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Model"]:not([disabled])') !== null`)
    await openComposerModelSettings(page)
    await wait(page, `document.querySelector('button[aria-label="Model speed"]') !== null`)
    const lightningOffset = await page.evaluate(`document.querySelector('button[aria-label="Model speed"]').getBoundingClientRect().left - document.querySelector('.model-control__surface').getBoundingClientRect().left`, decodeNumber)
    expect(await page.evaluate(`document.querySelector('button[aria-label="Model speed"]')?.getAttribute('aria-pressed')`)).toBe("false")
    const boltStyle = `(() => { const button = document.querySelector('button[aria-label="Model speed"]'); const svg = getComputedStyle(button.querySelector('svg')); const style = getComputedStyle(button); return { fill: svg.fill, color: style.color, border: style.borderTopWidth, background: style.backgroundColor } })()`
    const off = await page.evaluate(boltStyle, (value: unknown) => { const record = decodeRecord(value); return { ...record, fill: (decodeString)(record["fill"]), color: (decodeString)(record["color"]), border: (decodeString)(record["border"]), background: (decodeString)(record["background"]) } })
    expect(off).toMatchObject({ fill: "none", border: "0px", background: "rgba(0, 0, 0, 0)" })
    await page.evaluate(`document.querySelector('button[aria-label="Model speed"]').click(); [...document.querySelectorAll('.model-control__choices [role="option"]')].find(option=>option.textContent==='Fast').click()`)
    expect(await page.evaluate(`document.querySelector('button[aria-label="Model speed"]')?.getAttribute('aria-pressed')`)).toBe("true")
    await wait(page, `getComputedStyle(document.querySelector('button[aria-label="Model speed"]')).color !== ${JSON.stringify(off.color)}`)
    await Bun.sleep(200)
    const on = await page.evaluate(boltStyle, (value: unknown) => { const record = decodeRecord(value); return { ...record, fill: (decodeString)(record["fill"]), color: (decodeString)(record["color"]), border: (decodeString)(record["border"]), background: (decodeString)(record["background"]) } })
    expect(on).toMatchObject({ fill: on.color, border: "0px", background: "rgba(0, 0, 0, 0)" })
    expect(on.color).not.toBe(off.color)
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("High")
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Model"]')?.textContent`)).toContain("GPT-6 Sol")
    await Bun.write(join(captures, "composer-fast-desktop.png"), Buffer.from(await page.screenshot(), "base64"))
    expect(await page.evaluate(`window.composerRequests().length`)).toBe(0)
    await type(page, ".mini-composer__mount textarea", "Use fast model")
    await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Send prompt"]')?.click()`)
    expect(await page.evaluate(`window.composerRequests().at(-1)?.input`)).toMatchObject({ model: { id: "gpt-6-sol-fast", variant: "high" } })
    await page.evaluate(`document.querySelector('button[aria-label="Model speed"]').click(); [...document.querySelectorAll('.model-control__choices [role="option"]')].find(option=>option.textContent==='Standard').click()`)
    expect(await page.evaluate(`document.querySelector('button[aria-label="Model speed"]')?.getAttribute('aria-pressed')`)).toBe("false")
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("High")
    await page.evaluate(`document.querySelector('button[aria-label="Model speed"]').click(); [...document.querySelectorAll('.model-control__choices [role="option"]')].find(option=>option.textContent==='Fast').click()`)
    await page.evaluate(`document.querySelector('.model-control__switch')?.click()`)
    await wait(page, `document.querySelector('.model-control__model') !== null`)
    expect(await page.evaluate(`[...document.querySelectorAll('.model-control__model')].find(item => item.textContent.includes('GPT-6 Sol') && !item.textContent.includes('Fast'))?.getAttribute('aria-selected')`)).toBe("true")
    expect(await page.evaluate(`[...document.querySelectorAll('.model-control__model')].map(item => item.textContent.trim())`)).toEqual(expect.arrayContaining(["GLM Fast Latestglm-fast-latest", "Quant FP8 Fastquant-fp8-fast"]))
    expect(await page.evaluate(`[...document.querySelectorAll('.model-control__model')].some(item => item.textContent.includes('gpt-6-sol-fast') || item.textContent.includes('claude-opus-5-5-fast'))`)).toBe(false)
    await page.evaluate(`[...document.querySelectorAll('.model-control__model')].find(item => item.textContent.includes('Claude Opus 5.5'))?.click()`)
    expect(await page.evaluate(`document.querySelector('button[aria-label="Model speed"]')?.getAttribute('aria-pressed')`)).toBe("true")
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("No effort override")
    await type(page, ".mini-composer__mount textarea", "Use Claude fast")
    await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Send prompt"]')?.click()`)
    expect(await page.evaluate(`window.composerRequests().at(-1)?.input`)).toMatchObject({ model: { providerID: "anthropic", id: "claude-opus-5-5-fast" } })
    expect(await page.evaluate(`window.composerRequests().at(-1)?.input.model.variant`)).toBeUndefined()
    await page.evaluate(`document.querySelector('.model-control__switch')?.click()`)
    await page.evaluate(`[...document.querySelectorAll('.model-control__model')].find(item => item.textContent.includes('GPT-6 Lite'))?.click()`)
    await page.pressEscape()
    await openComposerModelSettings(page)
    const unavailable = await page.evaluate(`(() => { const button=document.querySelector('button[aria-label="Model speed"]'), surface=document.querySelector('.model-control__surface'); return { shown:!!button, reason:button?.getAttribute('aria-description') ?? null, rect:button?.getBoundingClientRect().width ?? 0, offset:button.getBoundingClientRect().left - surface.getBoundingClientRect().left } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, shown: (decodeBoolean)(record["shown"]), reason: (decodeNullable(decodeString))(record["reason"]), rect: (decodeNumber)(record["rect"]), offset: (decodeNumber)(record["offset"]) } })
    expect(unavailable.shown).toBe(true)
    expect(unavailable.reason).toContain("No alternate model speed")
    expect(unavailable.rect).toBe(44)
    expect(unavailable.offset).toBe(lightningOffset)
    await Bun.write(join(captures, "composer-fast-unavailable.png"), Buffer.from(await page.screenshot(), "base64"))
    await type(page, ".mini-composer__mount textarea", "Use Lite")
    await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Send prompt"]')?.click()`)
    expect(await page.evaluate(`window.composerRequests().at(-1)?.input`)).toMatchObject({ model: { providerID: "openai", id: "gpt-6-lite" } })
    await page.evaluate(`document.querySelector('.model-control__switch')?.click()`)
    await page.evaluate(`[...document.querySelectorAll('.model-control__model')].find(item => item.textContent.includes('Quant FP8 Fast'))?.click()`)
    await page.pressEscape()
    await openComposerModelSettings(page)
    expect(await page.evaluate(`document.querySelector('.model-control__switch span')?.textContent`)).toBe("Quant FP8 Fast")
    expect(await page.evaluate(`document.querySelector('button[aria-label="Model speed"]')?.getAttribute('aria-disabled')`)).toBe("true")
  } finally { await page.close() }
}, 30_000)

test("a Session already using a paired fast model displays its base and an active lightning on phone", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html?model=fast`)
    await wait(page, `document.querySelector('.composer__mobile-trigger:not([disabled])') !== null`)
    expect(await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.textContent`)).toBe("GSD · GPT-6 Sol · High")
    await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.click()`)
    await wait(page, `document.querySelector('.composer__selection-sheet button[aria-label="Model"]') !== null`)
    await openComposerModelSettings(page, '.composer__selection-sheet button[aria-label="Model"]')
    await wait(page, `document.querySelector('button[aria-label="Model speed"]') !== null`)
    const geometry = await page.evaluate(`(() => { const button=document.querySelector('button[aria-label="Model speed"]'), surface=document.querySelector('.model-control__surface'), control=button.getBoundingClientRect(), box=surface.getBoundingClientRect(); return { target:control.width>=44 && control.height>=44, contained:control.left>=box.left && control.right<=box.right, overflow:document.documentElement.scrollWidth>innerWidth, label:document.querySelector('.model-control__switch span')?.textContent ?? '', pressed:button.getAttribute('aria-pressed') } })()`)
    expect(geometry).toEqual({ target: true, contained: true, overflow: false, label: "GPT-6 Sol", pressed: "true" })
    await Bun.write(join(captures, "composer-fast-phone.png"), Buffer.from(await page.screenshot(), "base64"))
    await page.evaluate(`document.querySelector('button[aria-label="Model speed"]').click(); [...document.querySelectorAll('.model-control__choices [role="option"]')].find(option=>option.textContent==='Standard').click()`)
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("High")
    expect(await page.evaluate(`document.querySelector('button[aria-label="Model speed"]')?.getAttribute('aria-pressed')`)).toBe("false")
  } finally { await page.close() }
}, 30_000)

test("every effort level has a distinct gradient and AA hero text in both themes", async () => {
  const variants = ["none", "minimal", "low", "medium", "high", "xhigh", "max", "custom"]
  for (const theme of ["light", "dark"]) {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html?model=spectrum`)
      await page.setReducedMotion(true)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Model"]:not([disabled])') !== null`)
      await openComposerModelSettings(page)
      await wait(page, `document.querySelector('[role="slider"]') !== null`)
      await page.evaluate(`document.querySelector('[role="slider"]')?.focus()`)
      await page.pressKey("Home", "Home", 36)
      const views: { level: string; gradient: string; color: string; background: string }[] = []
      for (const [index] of variants.entries()) {
        if (index) await page.pressKey("ArrowRight", "ArrowRight", 39)
        views.push(await page.evaluate(`(() => { const surface=document.querySelector('.model-control__surface'), hero=surface.querySelector('.model-control__switch strong'), fill=surface.querySelector('.model-control__fill'); return { level:surface.dataset.level, gradient:getComputedStyle(fill).backgroundImage, color:getComputedStyle(hero).color, background:getComputedStyle(surface).backgroundColor } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, level: decodeString(record.level), gradient: decodeString(record.gradient), color: decodeString(record.color), background: decodeString(record.background) } }))
      }
      expect(views.map((view) => view.level)).toEqual([...variants.slice(0, -1), "fallback"])
      expect(new Set(views.map((view) => view.gradient)).size).toBe(8)
      expect(views.every((view) => view.gradient.startsWith("linear-gradient"))).toBe(true)
      for (const [index, view] of views.entries()) expect(contrast(view.color, view.background), `${theme} ${variants[index]}`).toBeGreaterThanOrEqual(4.5)
    } finally { await page.close() }
  }
}, 30_000)

test("effort thumb follows drag before snapping, keeps keyboard semantics and suppresses motion when requested", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Model"]:not([disabled])') !== null`)
    await openComposerModelSettings(page)
    await page.evaluate(`document.querySelector('[role="slider"]')?.focus()`)
    await page.pressKey("Home", "Home", 36)
    await page.evaluate(`(() => { const slider=document.querySelector('[role="slider"]'), r=slider.getBoundingClientRect(); slider.setPointerCapture=()=>{}; slider.dispatchEvent(new PointerEvent('pointerdown', { bubbles:true, pointerId:7, clientX:r.left, clientY:r.top+15 })); slider.dispatchEvent(new PointerEvent('pointermove', { bubbles:true, pointerId:7, clientX:r.left+r.width*.52, clientY:r.top+15 })); })()`)
    const dragging = await page.evaluate(`(() => { const slider=document.querySelector('[role="slider"]'), thumb=slider.querySelector('.model-control__thumb'), fill=slider.querySelector('.model-control__fill'), track=slider.querySelector('.model-control__track').getBoundingClientRect(), t=thumb.getBoundingClientRect(); return { position:(t.left+t.width/2-track.left)/track.width, committed:slider.getAttribute('aria-valuetext'), fill:fill.getBoundingClientRect().width/track.width } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, position: (decodeNumber)(record["position"]), committed: (decodeString)(record["committed"]), fill: (decodeNumber)(record["fill"]) } })
    expect(dragging.position).toBeGreaterThan(.45)
    expect(dragging.position).toBeLessThan(.6)
    expect(dragging.fill).toBeGreaterThanOrEqual(dragging.position)
    expect(dragging.fill - dragging.position).toBeLessThan(.12)
    expect(dragging.committed).toBe("Low")
    await page.evaluate(`(() => { const slider=document.querySelector('[role="slider"]'), r=slider.getBoundingClientRect(); slider.dispatchEvent(new PointerEvent('pointerup', { bubbles:true, pointerId:7, clientX:r.left+r.width*.52, clientY:r.top+15 })); })()`)
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("Medium")
    await wait(page, transitionsSettled)
    const mediumColor = await page.evaluate(`getComputedStyle(document.querySelector('.model-control__switch strong')).color`)
    await page.pressKey("ArrowLeft", "ArrowLeft", 37)
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("Low")
    await page.pressKey("End", "End", 35)
    expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("High")
    await wait(page, transitionsSettled)
    const normal = await page.evaluate(`(() => { const surface=document.querySelector('.model-control__surface'), fill=surface.querySelector('.model-control__fill'), slider=surface.querySelector('[role="slider"]'); return { color:getComputedStyle(surface.querySelector('.model-control__switch strong')).color, transition:getComputedStyle(fill).transitionDuration, target:slider.getBoundingClientRect().height } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, color: (decodeString)(record["color"]), transition: (decodeString)(record["transition"]), target: (decodeNumber)(record["target"]) } })
    expect(normal.target).toBeGreaterThanOrEqual(44)
    expect(await page.evaluate(`[...document.querySelectorAll('.model-control__hero button')].every(button => { const rect=button.getBoundingClientRect(); return rect.width>=44 && rect.height>=44 })`)).toBe(true)
    expect(normal.transition).not.toBe("0s")
    expect(normal.color).not.toBe(mediumColor)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.model-control__sparkles i')).animationName`)).toBe("composer-twinkle")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.model-control__sparkles')).animationName`)).toBe("composer-drift")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.model-control__sparkles')).animationDuration`)).toBe("4s")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.model-control__sparkles i')).animationDuration`)).toBe("1.6s")
    await page.setReducedMotion(true)
    const reduced = await page.evaluate(`(() => { const surface=document.querySelector('.model-control__surface'), fill=surface.querySelector('.model-control__fill'); return { transition:getComputedStyle(fill).transitionDuration, animation:getComputedStyle(surface.querySelector('.model-control__sparkles')).animationDuration } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transition: (decodeString)(record["transition"]), animation: (decodeString)(record["animation"]) } })
    expect(reduced.transition).toBe("0s")
    expect(reduced.animation).toBe("0s")
  } finally { await page.close() }
}, 30_000)

test("effort slider keeps its thumb inside the pill and reveals sparkles with effort", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Model"]:not([disabled])') !== null`)
    await openComposerModelSettings(page)
    await page.evaluate(`document.querySelector('[role="slider"]')?.focus()`)
    const geometry = () => page.evaluate(`(() => { const slider=document.querySelector('[role="slider"]'), track=slider.querySelector('.model-control__track'), t=track.getBoundingClientRect(), thumb=slider.querySelector('.model-control__thumb').getBoundingClientRect(), fill=slider.querySelector('.model-control__fill').getBoundingClientRect(); return { inside: thumb.left >= t.left - .5 && thumb.right <= t.right + .5 && thumb.top >= t.top - .5 && thumb.bottom <= t.bottom + .5, glow: Number(getComputedStyle(slider.querySelector('.model-control__sparkles')).opacity), sparkles: slider.querySelectorAll('.model-control__sparkles i').length, trackHeight: t.height, fillCoversThumb: fill.right >= thumb.right - .5 } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, inside: (decodeBoolean)(record["inside"]), glow: (decodeNumber)(record["glow"]), sparkles: (decodeNumber)(record["sparkles"]), trackHeight: (decodeNumber)(record["trackHeight"]), fillCoversThumb: (decodeBoolean)(record["fillCoversThumb"]) } })
    await page.evaluate(`document.querySelector('[aria-label="Clear reasoning effort override"]').click()`)
    await wait(page, transitionsSettled)
    const unselected = await geometry()
    expect(unselected.inside).toBe(true)
    expect(unselected.glow).toBe(0)
    expect(unselected.sparkles).toBeGreaterThan(6)
    expect(unselected.trackHeight).toBeGreaterThanOrEqual(44)
    expect(unselected.fillCoversThumb).toBe(true)
    await page.pressKey("Home", "Home", 36)
    await wait(page, transitionsSettled)
    const first = await geometry()
    expect(first.inside).toBe(true)
    expect(first.glow).toBeGreaterThan(0)
    await page.pressKey("End", "End", 35)
    await wait(page, transitionsSettled)
    const top = await geometry()
    expect(top.inside).toBe(true)
    expect(top.glow).toBe(1)
    expect(top.fillCoversThumb).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("model providers have a stronger divider and inset model rows without changing other pickers", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Model"]:not([disabled])') !== null`)
    await openComposerModels(page)
    await wait(page, `document.querySelector('.model-control__provider') !== null`)
    const style = await page.evaluate(`(() => { const header=document.querySelector('.model-control__provider'), model=header.nextElementSibling, list=document.querySelector('.model-control__surface .mini-picker__list'); return { weight:Number(getComputedStyle(header).fontWeight), modelWeight:Number(getComputedStyle(model).fontWeight), divider:getComputedStyle(header).borderBottomStyle, inset:model.getBoundingClientRect().left-header.getBoundingClientRect().left, agentUnchanged:!document.querySelector('.mini-picker__group:not(.model-control__provider)') } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, weight: (decodeNumber)(record["weight"]), modelWeight: (decodeNumber)(record["modelWeight"]), divider: (decodeString)(record["divider"]), inset: (decodeNumber)(record["inset"]), agentUnchanged: (decodeBoolean)(record["agentUnchanged"]) } })
    expect(style.weight).toBeGreaterThanOrEqual(style.modelWeight)
    expect(style.divider).toBe("solid")
    expect(style.inset).toBeGreaterThanOrEqual(12)
    expect(style.agentUnchanged).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("model search supports Enter, Escape back, and models without effort variants", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Model"]') !== null`)
    await openComposerModels(page)
    await type(page, "input[aria-label='Search models']", "Claude")
    await page.pressKey("Enter", "Enter", 13)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Model"]')?.textContent`)).toContain("Claude Opus 5.5")
    await openComposerModelSettings(page)
    await page.evaluate(`document.querySelector('.model-control__switch')?.click()`)
    await wait(page, `document.activeElement?.getAttribute('aria-label') === 'Search models'`)
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('[role="slider"]') !== null`)).toBe(true)
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('.model-control__surface') === null`)).toBe(true)
    await openComposerModels(page)
    await type(page, "input[aria-label='Search models']", "Lite")
    await page.pressKey("Enter", "Enter", 13)
    expect(await page.evaluate(`document.querySelector('.model-control__surface') === null`)).toBe(true)
    await openComposerModelSettings(page)
    expect(await page.evaluate(`document.querySelector('[role="slider"]') === null && document.querySelector('button[aria-label="Model speed"]')?.getAttribute('aria-disabled') === 'true'`)).toBe(true)
    await page.evaluate(`document.querySelector('.model-control__switch')?.click()`)
    expect(await page.evaluate(`document.querySelector('input[aria-label="Search models"]') !== null`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("paste, picker and drop add removable file chips and send exact file inputs", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 844)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
    await page.evaluate(`(() => { const bytes = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9WlFiZkAAAAASUVORK5CYII='), value => value.charCodeAt(0)); const file = new File([bytes], 'capture.png', { type: 'image/png' }); const transfer = new DataTransfer(); transfer.items.add(file); document.querySelector('.mini-composer__mount textarea').dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: transfer })); })()`)
    await wait(page, `document.querySelectorAll('.mini-composer__mount .composer__attachment').length === 1`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__attachment img') !== null`)).toBe(true)
    await wait(page, `document.querySelector('.mini-composer__mount .composer__attachment img')?.complete === true`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__attachment img')?.naturalWidth`)).toBe(1)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__attachment')?.textContent`)).toContain("B")
    await page.evaluate(`(() => { const input = document.querySelector('.mini-composer__mount input[type=file]'); const click = input.click.bind(input); input.click = () => { window.pickerOpened = true }; document.querySelector('.mini-composer__mount button[aria-label="Attach files"]').click(); input.click = click; const transfer = new DataTransfer(); transfer.items.add(new File(['file content'], 'notes.txt', { type: 'text/plain' })); input.files = transfer.files; input.dispatchEvent(new Event('change', { bubbles: true })); })()`)
    expect(await page.evaluate(`window.pickerOpened === true`)).toBe(true)
    await wait(page, `document.querySelectorAll('.mini-composer__mount .composer__attachment').length === 2`)
    await page.evaluate(`(() => { const transfer = new DataTransfer(); transfer.items.add(new File(['drop content'], 'drop.txt', { type: 'text/plain' })); document.querySelector('.mini-composer__mount .composer__row').dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: transfer })); })()`)
    await wait(page, `document.querySelectorAll('.mini-composer__mount .composer__attachment').length === 3`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__attachment')?.textContent`)).toContain("capture.png")
    expect(await page.evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth`)).toBe(true)
    await Bun.write(join(captures, "composer-attached-390-light.png"), Buffer.from(await page.screenshot(), "base64"))
    await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Remove notes.txt"]')?.click()`)
    expect(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .composer__attachment').length`)).toBe(2)
    await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Send prompt"]')?.click()`)
    await wait(page, `window.composerRequests().some(item => item.operation === 'session.prompt')`)
    expect(await page.evaluate(`window.composerRequests().at(-1)?.input`)).toMatchObject({ text: "", files: [{ name: "capture.png", uri: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9WlFiZkAAAAASUVORK5CYII=" }, { name: "drop.txt" }] })
    expect(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .composer__attachment').length`)).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("plain text paste remains native and oversized clipboard files fail visibly before submission", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
    expect(await page.evaluate(`(() => { const transfer = new DataTransfer(); transfer.setData('text/plain', 'plain words'); const event = new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: transfer }); document.querySelector('.mini-composer__mount textarea').dispatchEvent(event); return event.defaultPrevented })()`)).toBe(false)
    await page.evaluate(`(() => { const transfer = new DataTransfer(); transfer.items.add(new File([new Uint8Array(20 * 1024 * 1024 + 1)], 'too-large.png', { type: 'image/png' })); document.querySelector('.mini-composer__mount textarea').dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: transfer })); })()`)
    await wait(page, `document.querySelector('.mini-composer__mount .composer__attachment-error') !== null`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__attachment-error')?.textContent`)).toContain("20 MiB")
    expect(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .composer__attachment').length`)).toBe(0)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Send prompt"]')?.disabled`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("upload progress is visible and cancelling stops it without removing the attachment", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
    await page.evaluate(`(() => { const transfer = new DataTransfer(); transfer.items.add(new File(['content'], 'capture.png', { type: 'image/png' })); document.querySelector('.mini-composer__mount textarea').dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: transfer })); })()`)
    await wait(page, `document.querySelector('.mini-composer__mount .composer__attachment') !== null`)
    await page.evaluate(`window.composerSetUpload(37)`)
    await page.evaluate(`document.documentElement.dataset.keyboardOpen = ''`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__upload')?.textContent`)).toContain("37%")
    await page.evaluate(`document.querySelector('.mini-composer__mount .composer__upload button')?.click()`)
    expect(await page.evaluate(`window.composerRequests().at(-1)?.operation`)).toBe("upload.cancel")
    expect(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .composer__attachment').length`)).toBe(1)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__attachment-error') === null`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("coarse pointer restores 44px composer and repository targets", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1024, 768)
    await page.setCoarsePointer(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Agent"]') !== null`)
    expect(await page.evaluate(`[...document.querySelectorAll('.composer__controls button, .new-session-composer__repository button')].every(button => button.getBoundingClientRect().height >= 44)`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("phone upload progress owns its appearance and tablet picker caps stop at 1280px", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount .mini-picker__trigger:not([disabled])') !== null`)
    for (const [width, rem] of [[1279, 7], [1280, 10]] as const) {
      await page.setViewport(width, 900)
      const cap = await page.evaluate(`({actual:parseFloat(getComputedStyle(document.querySelector('.mini-composer__mount .mini-picker__trigger')).maxInlineSize),root:parseFloat(getComputedStyle(document.documentElement).fontSize)})`, (value: unknown) => { const record = decodeRecord(value); return { ...record, actual: (decodeNumber)(record["actual"]), root: (decodeNumber)(record["root"]) } })
      expect(cap.actual).toBe(cap.root * rem)
    }
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await page.evaluate(`(()=>{const transfer=new DataTransfer();transfer.items.add(new File(['content'],'capture.png',{type:'image/png'}));document.querySelector('.mini-composer__mount textarea').dispatchEvent(new ClipboardEvent('paste',{bubbles:true,cancelable:true,clipboardData:transfer}));})()`)
    await wait(page, `document.querySelector('.mini-composer__mount .composer__attachment') !== null`)
    await page.evaluate(`window.composerSetUpload(37)`)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.mini-composer__mount .composer__upload progress')).appearance`)).toBe("none")
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__upload progress').value`)).toBe(37)
  } finally { await page.close() }
}, 30_000)

test("composer states and effort surface retain layout at four sizes in both themes", async () => {
  for (const [width, height] of [[390, 844], [820, 1180], [1024, 768], [1440, 900]]) for (const theme of ["light", "dark"]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Model"]:not([disabled])') !== null`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await Bun.sleep(600)
      const idle = await page.evaluate(`document.querySelector('.mini-composer__mount .composer__row').getBoundingClientRect().height`, decodeNumber)
      for (const state of ["idle", "running", "waiting", "goal"]) {
      await page.evaluate(`window.composerSetStatus(${JSON.stringify(state)})`)
      if (state === "waiting") expect(await page.evaluate(`document.querySelector('.transcript .transcript-activity__status--attention') !== null`)).toBe(true)
      const rowHeight = await page.evaluate(`document.querySelector('.mini-composer__mount .composer__row').getBoundingClientRect().height`)
      if (state !== "idle" && width! < 768) expect(rowHeight).toBeGreaterThanOrEqual(idle)
      else expect(rowHeight).toBe(idle)
      if (state !== "idle" && width! < 768) expect(rowHeight).toBeLessThanOrEqual(idle + 64)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= document.documentElement.clientWidth`)).toBe(true)
      expect(await page.evaluate(`(() => { const row = document.querySelector('.mini-composer__mount .composer__row').getBoundingClientRect(); return [...document.querySelectorAll('.mini-composer__mount .composer__controls button')].filter(item => item.getBoundingClientRect().width > 0 && getComputedStyle(item).visibility !== 'hidden').every(item => { const rect = item.getBoundingClientRect(); return rect.left >= row.left - 1 && rect.right <= row.right + 1 }) })()`)).toBe(true)
      const overlaps = await page.evaluate(`(() => { const controls = [...document.querySelectorAll('.mini-composer__mount .composer__controls button')].filter(item => item.getBoundingClientRect().width > 0 && getComputedStyle(item).visibility !== 'hidden'); return controls.flatMap((a, index) => controls.slice(index + 1).flatMap(b => { const x = a.getBoundingClientRect(), y = b.getBoundingClientRect(); return x.right <= y.left || y.right <= x.left || x.bottom <= y.top || y.bottom <= x.top ? [] : [a.className + ' / ' + b.className] })) })()`)
      expect(overlaps).toEqual([])
      await Bun.sleep(240)
      await Bun.write(join(captures, `composer-${state}-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
      }
      if (width! < 768) await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.click()`)
      await openComposerModelSettings(page, width! < 768 ? '.composer__selection-sheet button[aria-label="Model"]' : undefined)
      await wait(page, `document.querySelector('.model-control__surface') !== null`)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.model-control__surface')).animationName`)).toBe("none")
      await Bun.write(join(captures, `composer-effort-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
    } finally { await page.close() }
  }
}, 90_000)

test("file suggestions show complete paths across the row and wrap without clipping at narrow widths", async () => {
  for (const width of [320, 390, 768, 1440]) for (const theme of ["light", "dark"]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      if (width < 768) await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      const input = '.mini-composer__mount textarea[aria-label="Message your agent"]'
      await wait(page, `document.querySelector(${JSON.stringify(input)}) !== null`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await type(page, input, "@agent.ts")
      await wait(page, `document.querySelectorAll('.mini-composer__mount [role="option"]').length === 3`)
      await page.evaluate("document.fonts.ready")
      await page.evaluate(`Promise.all(document.querySelector('.mini-composer__suggestions').getAnimations().map(animation => animation.finished))`)
      const layout = await page.evaluate(`(() => ({
        overflow: document.documentElement.scrollWidth > innerWidth,
        rows: [...document.querySelectorAll('.mini-composer__mount [role="option"]')].map(row => {
          const label = row.querySelector('span'), box = label.getBoundingClientRect(), rect = row.getBoundingClientRect(), style = getComputedStyle(row), range = document.createRange();
          range.selectNodeContents(label);
          return { text: label.textContent, clipped: label.scrollWidth > label.clientWidth || [...range.getClientRects()].some(part => part.left < box.left - 1 || part.right > box.right + 1 || part.top < rect.top || part.bottom > rect.bottom), unused: rect.width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight) - box.width, height: rect.height, lines: box.height / parseFloat(getComputedStyle(label).lineHeight) };
        })
      }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), rows: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), clipped: (decodeBoolean)(record["clipped"]), unused: (decodeNumber)(record["unused"]), height: (decodeNumber)(record["height"]), lines: (decodeNumber)(record["lines"]) } }))(record["rows"]) } })
      expect(layout.overflow).toBe(false)
      expect(layout.rows.map((row) => row.text).toSorted()).toEqual([
        "@packages/core/src/config/plugin/agent.ts",
        "@packages/core/src/plugin/agent.ts",
        "@packages/core/src/session/runner/agent.ts",
      ])
      for (const row of layout.rows) {
        expect(row.clipped).toBe(false)
        expect(Math.abs(row.unused)).toBeLessThanOrEqual(1)
        expect(row.height).toBeGreaterThanOrEqual(width < 768 ? 44 : 36)
      }
      if (width < 768) expect(layout.rows[2]!.lines).toBeGreaterThan(1)
      await page.pressKey("ArrowDown", "ArrowDown", 40)
      await page.pressKey("Enter", "Enter", 13)
      expect(await page.evaluate(`document.querySelector(${JSON.stringify(input)}).value`)).toBe(`${layout.rows[1]!.text} `)
      await type(page, input, "@agent.ts")
      await wait(page, `document.querySelectorAll('.mini-composer__mount [role="option"]').length === 3`)
      await page.evaluate(`document.querySelectorAll('.mini-composer__mount [role="option"]')[2].click()`)
      expect(await page.evaluate(`document.querySelector(${JSON.stringify(input)}).value`)).toBe("@packages/core/src/session/runner/agent.ts ")
    } finally { await page.close() }
  }
}, 120_000)

test("keyboard and mouse autocomplete, pending identity, and creation work across four sizes and themes", async () => {
  for (const [width, height] of [[390, 844], [820, 1180], [1024, 768], [1440, 900]]) {
    for (const theme of ["light", "dark"]) {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width!, height!)
        await page.injectOnNewDocument(`localStorage.removeItem('ycoding.remote.recent-models'); localStorage.removeItem('ycoding.remote.preferred-model')`)
        await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
        await wait(page, `document.querySelectorAll('.composer textarea').length === 2`)
        await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
        const input = ".mini-composer__mount textarea"
        for (const [trigger, choice, expected] of [["/pla", "/plan", "/plan "], ["@rev", "@reviewer", "@reviewer "], ["$aud", "$audit", "$audit "], ["#rev", "Reviewer", "@reviewer "]] as const) {
          await type(page, input, trigger)
          await wait(page, `document.querySelector('.mini-composer__mount [role="option"]')?.textContent?.includes(${JSON.stringify(choice)}) === true`)
          if (trigger === "/pla" || trigger === "$aud") await page.pressKey("Enter", "Enter", 13)
          else await page.evaluate(`document.querySelector('.mini-composer__mount [role="option"]')?.click()`)
          expect(await page.evaluate(`document.querySelector(${JSON.stringify(input)})?.value`)).toBe(expected)
        }
        await type(page, input, "@apps/web")
        await wait(page, `document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]')?.textContent?.includes('composer.tsx') === true`)
        await page.evaluate(`document.querySelector('.mini-composer__mount [role="option"]')?.click()`)
        expect(await page.evaluate(`document.querySelector(${JSON.stringify(input)})?.value`)).toContain("composer.tsx")
        await type(page, input, "@")
        await wait(page, `document.querySelectorAll('.mini-composer__mount [role="option"] small').length >= 2`)
        const suggestionLayout = await page.evaluate(`(() => { const items = [...document.querySelectorAll('.mini-composer__mount [role="option"] small')].filter(item => item.textContent.trim()); return { starts: items.map(item => item.getBoundingClientRect().left), lines: items.map(item => Math.round(item.getBoundingClientRect().height / parseFloat(getComputedStyle(item).lineHeight))) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, starts: (decodeArray(decodeNumber))(record["starts"]), lines: (decodeArray(decodeNumber))(record["lines"]) } })
        expect(new Set(suggestionLayout.starts).size).toBe(1)
        expect(suggestionLayout.lines.every((lines) => lines === 1)).toBe(true)
        if (width === 390 && theme === "light") {
          await type(page, input, "@slow")
          await Bun.sleep(250)
          await type(page, input, "@apps")
          await wait(page, `document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]')?.textContent?.includes('composer.tsx') === true`)
          await Bun.sleep(420)
          expect(await page.evaluate(`document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]')?.textContent?.includes('slow.txt') ?? false`)).toBe(false)
        }
        if (width! < 768) {
          await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.click()`)
          expect(await page.evaluate(`document.querySelector('.composer__selection-sheet')?.closest('dialog')?.matches(':modal') === true`)).toBe(true)
        }
        await page.evaluate(`document.querySelector(${JSON.stringify(width! < 768 ? '.composer__selection-sheet button[aria-label="Agent"]' : '.mini-composer__mount .composer__controls button[aria-label="Agent"]')})?.click()`)
        await wait(page, `document.querySelector('.mini-picker__surface [role="option"]') !== null`)
        if (width! < 768) await frame(page,".mini-picker__surface")
        if (width! < 768) expect(await page.evaluate(`(() => { const item=[...document.querySelectorAll('.mini-picker__surface [role="option"]')].find(node=>node.textContent.includes('architect')), rect=item.getBoundingClientRect(); return item.contains(document.elementFromPoint((rect.left+rect.right)/2,(rect.top+rect.bottom)/2)); })()`)).toBe(true)
        expect(await page.evaluate(`[...document.querySelectorAll('.mini-picker__surface [role="option"]')].map(item => item.textContent.trim())`)).toEqual(["GSD", "architect"])
        expect(await page.evaluate(`document.querySelector('.mini-picker__surface')?.classList.contains('mini-picker__surface--sheet')`)).toBe(width! < 768)
        await page.evaluate(`[...document.querySelectorAll('.mini-picker__surface [role="option"]')].find(item => item.textContent.includes('architect'))?.click()`)
        await openComposerModelSettings(page, width! < 768 ? '.composer__selection-sheet button[aria-label="Model"]' : undefined)
        await wait(page, `document.querySelector('.model-control__switch') !== null`)
        if (width! < 768) expect(await page.evaluate(`(() => { const item=document.querySelector('.model-control__switch'), rect=item.getBoundingClientRect(); return item.contains(document.elementFromPoint((rect.left+rect.right)/2,(rect.top+rect.bottom)/2)); })()`)).toBe(true)
        await page.evaluate(`document.querySelector('.model-control__switch')?.click()`)
        await wait(page, `document.querySelector('.mini-picker__search') !== null`)
        expect(await page.evaluate(`[...document.querySelectorAll('.mini-picker__group')].map(item => item.textContent.trim())`)).toEqual(["OpenAI", "Anthropic"])
        await page.evaluate(`(() => { const field = document.querySelector('.mini-picker__search'); field.value = 'Claude'; field.dispatchEvent(new InputEvent('input', { bubbles: true })); })()`)
        await page.evaluate(`document.querySelector('.model-control__surface [role="option"]')?.click()`)
        await wait(page, `document.querySelector('[role="slider"][aria-label="Reasoning effort"]') !== null`)
        await page.evaluate(`document.querySelector('[role="slider"][aria-label="Reasoning effort"]')?.focus()`)
        await page.pressKey("End", "End", 35)
        expect(await page.evaluate(`document.querySelector('[role="slider"]')?.getAttribute('aria-valuetext')`)).toBe("Max")
        await page.pressEscape()
        await wait(page, `document.querySelector('.model-control__surface') === null`)
        if (width! < 768) {
          expect(await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.textContent`)).toContain("architect · Claude Opus 5.5 · Max")
          expect(await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.classList.contains('composer__mobile-trigger--pending')`)).toBe(true)
          expect(await page.evaluate(`document.querySelector('.composer__mobile-trigger')?.getAttribute('aria-description')`)).toBe("applies with your next send")
          await page.pressEscape()
          await wait(page, `document.querySelector('.composer__selection-sheet') === null`)
          expect(await page.evaluate(`document.querySelector('.composer__selection-sheet') === null`)).toBe(true)
        }
        await type(page, input, "Review $audit")
        await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Send prompt"]')?.click()`)
        expect(await page.evaluate(`window.composerRequests().at(-1)?.input`)).toMatchObject({ text: "Review $audit", skills: ["audit"], agent: "architect", model: { id: "claude-opus-5-5", variant: "max" } })
        await type(page, input, "/plan now")
        await page.evaluate(`document.querySelector('.mini-composer__mount .composer__delivery-toggle')?.click()`)
        await page.pressKey("Enter", "Enter", 13)
        expect(await page.evaluate(`window.composerRequests().at(-1)`)).toMatchObject({ operation: "session.command", input: { command: "plan", arguments: "now", delivery: "queue", model: { variant: "max" } } })
        expect(await page.evaluate(`window.composerRequests().at(-1)?.input.agent`)).toBeUndefined()
        await page.evaluate(`document.querySelector('main > button')?.click()`)
        await wait(page, `document.querySelector('.mini-composer__mount button[aria-label="Interrupt the running step"]') !== null`)
        await page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Interrupt the running step"]')?.click()`)
        expect(await page.evaluate(`window.composerRequests().at(-1)?.operation`)).toBe("session.interrupt")
        await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="Repository"]')?.click()`)
        await wait(page, `document.querySelector('.mini-picker__surface [role="option"]') !== null`)
        await page.evaluate(`[...document.querySelectorAll('.mini-picker__surface [role="option"]')].find(item => item.textContent.includes('Other repository'))?.click()`)
        await type(page, ".new-session-composer textarea", "Use @apps/web")
        await wait(page, `document.querySelector('.new-session-composer [role="listbox"][aria-label="Suggestions"]')?.textContent?.includes('composer.tsx') === true`)
        await page.evaluate(`document.querySelector('.new-session-composer [role="option"]')?.click()`)
        await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="New chat"]')?.click()`)
        await wait(page, `document.querySelector('output')?.textContent?.includes('ses_created') === true`)
        expect(await page.evaluate(`window.composerRequests().at(-1)?.input`)).toMatchObject({ workspaceID: "work_two", model: { providerID: "anthropic", id: "claude-opus-5-5", variant: "max" }, prompt: { text: "Use @apps/web/src/remote/ui/composer.tsx", files: [{ uri: "file:///workspace/ycoding/apps/web/src/remote/ui/composer.tsx", mention: { start: 4, text: "@apps/web/src/remote/ui/composer.tsx" } }] } })
        const layout = await page.evaluate(`(() => { const rows = [...document.querySelectorAll('.composer__row')]; const controls = [...document.querySelectorAll('.composer__controls button')].filter(button=>button.getBoundingClientRect().width>0); return { overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth, controlsInside: rows.every(row => [...row.querySelectorAll('.composer__controls button')].every(button => button.getBoundingClientRect().right <= row.getBoundingClientRect().right + 1)), touchTargets: controls.every(button => button.getBoundingClientRect().width >= 44 && button.getBoundingClientRect().height >= 44) }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), controlsInside: (decodeBoolean)(record["controlsInside"]), touchTargets: (decodeBoolean)(record["touchTargets"]) } })
        expect(layout.overflow).toBe(false)
        expect(layout.controlsInside).toBe(true)
        if (width! < 768) expect(layout.touchTargets).toBe(true)
        await Bun.write(join(captures, `composer-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
      } finally { await page.close() }
    }
  }
}, 180_000)

test("selected slash, dollar, at and hash suggestions dispatch their TUI-equivalent operations", async () => {
  const page = await browser!.openPage()
  const input = ".mini-composer__mount textarea"
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector(${JSON.stringify(input)}) !== null`)
    const select = async (text: string, label: string) => {
      await type(page, input, text)
      await wait(page, `[...document.querySelectorAll('.mini-composer__mount [role="option"]')].some(item => item.textContent.includes(${JSON.stringify(label)}))`)
      await page.evaluate(`[...document.querySelectorAll('.mini-composer__mount [role="option"]')].find(item => item.textContent.includes(${JSON.stringify(label)}))?.click()`)
    }
    const send = () => page.evaluate(`document.querySelector('.mini-composer__mount button[aria-label="Send prompt"]')?.click()`)
    const operations = () => page.evaluate(`window.composerRequests()`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, operation: (decodeString)(record["operation"]), input: ((value: unknown) => value)(record["input"]) } }))

    await select("/go", "/goal")
    await type(page, input, "/goal keep progress. Ship safely")
    await send()
    await wait(page, `window.composerRequests().some(item => item.operation === 'session.goal.set')`)
    expect((await operations()).map((item) => item.operation)).toEqual(["session.goal.set"])
    expect((await operations())[0]?.input).toEqual({ goal: "keep progress. Ship safely" })

    await select("$gpt-", "$gpt-subgent-routing")
    await send()
    await wait(page, `window.composerRequests().length >= 2`)
    expect((await operations()).slice(1).map((item) => item.operation)).toEqual(["session.prompt"])
    expect((await operations())[1]?.input).toMatchObject({ skills: ["gpt-subgent-routing"] })

    await select("#aud", "Audit")
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(input)})?.value`)).toBe("$audit ")
    await send()
    await wait(page, `window.composerRequests().length >= 3`)
    expect((await operations()).slice(2).map((item) => item.operation)).toEqual(["session.prompt"])
    expect((await operations())[2]?.input).toMatchObject({ skills: ["audit"] })

    await select("#rev", "Reviewer")
    expect(await page.evaluate(`document.querySelector(${JSON.stringify(input)})?.value`)).toBe("@reviewer ")
    await send()
    await wait(page, `window.composerRequests().length >= 4`)
    expect((await operations())[3]).toMatchObject({ operation: "session.prompt", input: { agents: [{ name: "reviewer", mention: { text: "@reviewer" } }] } })

    await select("@apps/web", "composer.tsx")
    await send()
    await wait(page, `window.composerRequests().length >= 5`)
    expect((await operations())[4]).toMatchObject({ operation: "session.prompt", input: { files: [{ uri: "file:///workspace/ycoding/apps/web/src/remote/ui/composer.tsx", mention: { text: "@apps/web/src/remote/ui/composer.tsx" } }] } })

    await select("/front", "/frontend-workflow")
    await send()
    await wait(page, `window.composerRequests().length >= 6`)
    expect((await operations())[5]).toMatchObject({ operation: "session.skill", input: { skill: "frontend-workflow" } })
    expect((await operations()).filter((item) => item.operation === "session.prompt")).toHaveLength(4)

    await select("/pla", "/plan")
    await type(page, input, "/plan now")
    await send()
    await wait(page, `window.composerRequests().length >= 7`)
    expect((await operations())[6]).toMatchObject({ operation: "session.command", input: { command: "plan", arguments: "now" } })

    await type(page, input, "/notacommand hi")
    await send()
    await wait(page, `window.composerRequests().length >= 8`)
    expect((await operations())[7]).toMatchObject({ operation: "session.prompt", input: { text: "/notacommand hi" } })

    await type(page, input, "/Users/me/file.ts explain")
    await send()
    await wait(page, `window.composerRequests().length >= 9`)
    expect((await operations())[8]).toMatchObject({ operation: "session.prompt", input: { text: "/Users/me/file.ts explain" } })

    await type(page, input, "/autonomous now")
    await send()
    await wait(page, `window.composerRequests().length >= 10`)
    expect((await operations())[9]).toMatchObject({ operation: "session.prompt", input: { text: "/autonomous now" } })
    expect(await page.evaluate(`document.querySelector('dialog.overlay--autonomous[open]')`)).toBeNull()
    expect((await operations()).filter((item) => item.operation === "session.prompt")).toHaveLength(7)

    await type(page, ".new-session-composer textarea", "/go")
    expect(await page.evaluate(`[...document.querySelectorAll('.new-session-composer [role="option"]')].map((option) => option.textContent ?? '')`)).not.toContainEqual(expect.stringContaining("/goal"))
    await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="Repository"]')?.click()`)
    await wait(page, `document.querySelector('.mini-picker__surface [role="option"]') !== null`)
    await page.evaluate(`[...document.querySelectorAll('.mini-picker__surface [role="option"]')].find(item => item.textContent.includes('Other repository'))?.click()`)
    await type(page, ".new-session-composer textarea", "/goal new objective")
    await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="New chat"]')?.click()`)
    expect(await page.evaluate(`document.querySelector('.new-session-composer [role="alert"]')?.textContent ?? ''`)).toContain("Open a session")
    expect((await operations()).filter((item) => item.operation === "session.create")).toHaveLength(0)
  } finally { await page.close() }
}, 30_000)

for (const [width, height] of [[390, 844], [1440, 900]]) for (const reduced of [false, true]) {
  test(`setting a goal keeps one stable announced indicator at ${width} reduced ${reduced}`, async () => {
  const mount = ".workspace__main .mini-composer__mount"
  const stable = [".composer", ".composer__input", ".mini-composer__send", ".composer__attach", ".composer__delivery-toggle", ".session-status__autonomous-trigger", ".session-status__goal-trigger"]
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      if (width === 390) await page.setCoarsePointer(true)
      await page.setReducedMotion(reduced)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goalGate=1&goal=none`)
      await wait(page, `document.querySelector('${mount} textarea') !== null && document.querySelector('${mount} .session-status__goal-trigger') !== null`)
      await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden'; })()`)
      const geometry = () => page.evaluate(`${JSON.stringify(stable)}.map(selector => { const element = document.querySelector('${mount} ' + selector); if (!element) return null; const box = element.getBoundingClientRect(); return [box.x, box.y, box.width, box.height].map(value => Math.round(value * 10) / 10) })`, decodeArray(decodeNullable(decodeArray(decodeNumber))))
      const chipSelector = `${mount} .session-status__goal-trigger .session-status__goal-progress`
      const modeBoxes = `[...document.querySelectorAll('#session-companion-panel .session-status__mode')].map(chip => { const box = chip.getBoundingClientRect(), span = chip.querySelector('.session-status__mode-full'), range = document.createRange(); range.selectNodeContents(span); const text = range.getBoundingClientRect(); return { mode: chip.dataset.mode, readable: text.width > 0 && box.width >= 20 && text.left >= box.left - 0.5 && text.right <= box.right + 0.5 } })`
      const inspectModes = async () => {
        await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
        await wait(page, `document.querySelectorAll('#session-companion-panel .session-status__mode').length === 2`)
        const result = await page.evaluate(modeBoxes)
        await page.evaluate(`document.querySelector(${JSON.stringify(width === 390 ? ".companion__back" : '[aria-label="Close Session companion"]')}).click()`)
        await wait(page, `document.querySelector('#session-companion-panel') === null || document.querySelector('#session-companion-panel').getAttribute('aria-hidden') === 'true'`)
        await wait(page, `document.querySelector('.app--team-open') === null`)
        return result
      }
      const idle = await geometry()
      expect(idle.every((box) => box !== null)).toBe(true)
      expect(await inspectModes()).toEqual([{ mode: "permissions", readable: true }, { mode: "guardrails", readable: true }])
      const send = `document.querySelector('${mount} button[aria-label="Send prompt"]')?.click()`
      await type(page, `${mount} textarea`, "/goal ship it safely")
      await page.evaluate(send)
      await wait(page, `window.remoteMutationReport().some(item => item.operation === 'session.goal.set')`)
      await wait(page, `document.querySelector('${mount} .session-status__goal-trigger .session-status__goal-progress') !== null`)

      expect(await inspectModes()).toEqual([{ mode: "permissions", readable: true }, { mode: "guardrails", readable: true }])
      const indicatorBounds = await page.evaluate(`(() => { const chip = document.querySelector('${chipSelector}'), composer = document.querySelector('${mount} .composer'), goal = document.querySelector('${mount} .session-status__goal-trigger'), chipBox = chip.getBoundingClientRect(), composerBox = composer.getBoundingClientRect(), goalBox = goal.getBoundingClientRect(), controls = ['.composer__attach', '.composer__delivery-toggle', '.mini-composer__send', '.session-status__autonomous-trigger', '.session-status__goal-trigger']; return { insideComposer: chipBox.left >= composerBox.left && chipBox.right <= composerBox.right && chipBox.top >= composerBox.top && chipBox.bottom <= composerBox.bottom, insideGoalTrigger: goal.contains(chip) && chipBox.left >= goalBox.left && chipBox.right <= goalBox.right && chipBox.top >= goalBox.top && chipBox.bottom <= goalBox.bottom, overlaps: controls.filter(selector => { const control = document.querySelector('${mount} ' + selector); if (control.contains(chip)) return false; const box = control.getBoundingClientRect(); return chipBox.left < box.right && chipBox.right > box.left && chipBox.top < box.bottom && chipBox.bottom > box.top }) } })()`)
      expect(indicatorBounds).toEqual({ insideComposer: true, insideGoalTrigger: true, overlaps: [] })

      const pending = await page.evaluate(`(() => { const chip = document.querySelector('${chipSelector}'), trigger = document.querySelector('${mount} .session-status__goal-trigger'), field = document.querySelector('${mount} textarea'); return { enabled: !field.disabled, draft: field.value, busy: trigger.getAttribute('aria-busy'), name: trigger.getAttribute('aria-label'), chip: chip.innerText.trim(), chipHidden: chip.getAttribute('aria-hidden'), dots: chip.querySelectorAll('.transcript-dot-trail').length, announced: document.querySelector('${mount} .session-status__announce[role="status"]')?.textContent?.trim() ?? '', dotAnimation: chip.querySelector('.transcript-dot-trail span') ? getComputedStyle(chip.querySelector('.transcript-dot-trail span')).animationName : 'missing', chipAnimation: getComputedStyle(chip).animationName } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, enabled: (decodeBoolean)(record["enabled"]), draft: (decodeString)(record["draft"]), busy: (decodeNullable(decodeString))(record["busy"]), name: (decodeNullable(decodeString))(record["name"]), chip: (decodeString)(record["chip"]), chipHidden: (decodeNullable(decodeString))(record["chipHidden"]), dots: (decodeNumber)(record["dots"]), announced: (decodeString)(record["announced"]), dotAnimation: (decodeString)(record["dotAnimation"]), chipAnimation: (decodeString)(record["chipAnimation"]) } })
      expect(pending).toMatchObject({ enabled: true, draft: "", busy: "true", name: "Setting goal", chip: "Goal…", chipHidden: "true", dots: 1, announced: "Setting goal…" })
      expect(pending.dotAnimation === "none").toBe(reduced)
      expect(pending.chipAnimation === "none").toBe(reduced)
      expect(await geometry()).toEqual(idle)
      expect(await inspectModes()).toEqual([{ mode: "permissions", readable: true }, { mode: "guardrails", readable: true }])
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      if (!reduced) await Bun.sleep(300)
      if (!reduced) await Bun.write(join(captures, `composer-goal-setting-${width}.png`), Buffer.from(await page.screenshot(), "base64"))

      await type(page, `${mount} textarea`, "keep working meanwhile")
      expect(await page.evaluate(`document.querySelector('${mount} button[aria-label="Send prompt"]').disabled`)).toBe(false)
      await page.evaluate(send)
      await wait(page, `window.remoteMutationReport().some(item => item.operation === 'session.prompt' && item.input?.text === 'keep working meanwhile')`)
      await wait(page, `document.querySelector('${mount} textarea').value === ''`)

      await type(page, `${mount} textarea`, "/goal another objective")
      await page.evaluate(send)
      await wait(page, `document.querySelector('.notice-strip')?.textContent?.includes('A goal is already being set for this Session.') === true`)
      expect(await page.evaluate(`window.remoteMutationReport().filter(item => item.operation === 'session.goal.set').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelector('${mount} textarea').value`)).toBe("/goal another objective")
      await type(page, `${mount} textarea`, "")

      await page.evaluate(`document.querySelector('${mount} .session-status__goal-trigger')?.click()`)
      await wait(page, `document.querySelector('${goalPanel(width!)} input[aria-label="Goal"]') !== null`)
      await type(page, `${goalPanel(width!)} input[aria-label='Goal']`, "second from popover")
      expect(await page.evaluate(`document.querySelector('${goalPanel(width!)} button[type="submit"]').disabled`)).toBe(true)
      await page.pressEscape()

      await page.evaluate(`window.remoteReleaseGoal('ok')`)
      await wait(page, `document.querySelector('${mount} .session-status__goal-trigger .session-status__goal-progress') === null`)
      await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
      await wait(page, `document.querySelector('#session-companion-panel .session-status__active-goal') !== null`)
      const settled = await page.evaluate(`(() => { const trigger = document.querySelector('${mount} .session-status__goal-trigger'); return { busy: trigger.getAttribute('aria-busy'), name: trigger.getAttribute('aria-label'), announced: document.querySelector('${mount} .session-status__announce[role="status"]')?.textContent?.trim() ?? 'missing', goal: document.querySelector('#session-companion-panel .session-status__active-goal')?.textContent?.trim() ?? '' } })()`)
      expect(settled).toEqual({ busy: null, name: "Goal active", announced: "", goal: "Goal active · ship it safely" })
    } finally { await page.close() }
  }, 90_000)
}

test("a failed or uncertain composer goal returns to the empty draft with its outcome toast", async () => {
  const mount = ".workspace__main .mini-composer__mount"
  for (const [result, toast] of [["failed", "failed"], ["unknown", "unknown"]] as const) {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goalGate=1&goal=none`)
      await wait(page, `document.querySelector('${mount} textarea') !== null`)
      await type(page, `${mount} textarea`, "/goal ship it safely")
      await page.evaluate(`document.querySelector('${mount} button[aria-label="Send prompt"]')?.click()`)
      await wait(page, `document.querySelector('${mount} .session-status__goal-trigger .session-status__goal-progress') !== null`)
      await page.evaluate(`window.remoteReleaseGoal(${JSON.stringify(result)})`)
      await wait(page, `document.querySelector('.mutation-toast--${toast}') !== null`)
      expect(await page.evaluate(`document.querySelector('.mutation-toast')?.textContent ?? ''`)).toContain("Set goal")
      expect(await page.evaluate(`document.querySelector('${mount} textarea').value`)).toBe("/goal ship it safely")
      expect(await page.evaluate(`document.querySelector('${mount} .session-status__goal-progress') === null && document.querySelector('${mount} .session-status__goal-trigger').getAttribute('aria-busy') === null`)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport().filter(item => item.operation === 'session.goal.set').length`)).toBe(1)
    } finally { await page.close() }
  }
}, 60_000)

test("suggestions offer a named Close and stay dismissed on an unchanged token after Close, an outside press, or Escape", async () => {
  for (const [width, height, coarse] of [[390, 844, true], [768, 1024, false], [1440, 900, false]] as const) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      if (coarse) await page.setCoarsePointer(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
      const field = ".mini-composer__mount textarea"
      const state = () => page.evaluate(`(async () => {
        await Promise.all((document.querySelector('.mini-composer__mount .mini-composer__suggestions')?.getAnimations() ?? []).map((animation) => animation.finished))
        const field = document.querySelector(${JSON.stringify(field)}), panel = document.querySelector('.mini-composer__mount .mini-composer__suggestions'), close = panel?.querySelector('.mini-composer__suggestions-head button'), rect = close?.getBoundingClientRect()
        return { open: panel !== null && panel.querySelector('[role="listbox"][aria-label="Suggestions"]') !== null, expanded: field.getAttribute('aria-expanded'), value: field.value, focused: document.activeElement === field,
          close: close?.textContent?.trim() ?? '', name: close?.getAttribute('aria-label') ?? '', hit: rect ? [rect.width, rect.height] : [0, 0], options: panel?.querySelectorAll('[role="option"]').length ?? 0, overflow: document.documentElement.scrollWidth > innerWidth }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, open: (decodeBoolean)(record["open"]), expanded: (decodeNullable(decodeString))(record["expanded"]), value: (decodeString)(record["value"]), focused: (decodeBoolean)(record["focused"]), close: (decodeString)(record["close"]), name: (decodeString)(record["name"]), hit: (decodeArray(decodeNumber))(record["hit"]), options: (decodeNumber)(record["options"]), overflow: (decodeBoolean)(record["overflow"]) } })
      await type(page, field, "$")
      await wait(page, `document.querySelectorAll('.mini-composer__mount [role="option"]').length === 66`)
      const open = await state()
      expect(open).toMatchObject({ open: true, expanded: "true", value: "$", close: "Close", overflow: false })
      expect(open.name).toContain("Close")
      expect(open.hit[1]).toBeGreaterThanOrEqual(coarse ? 44 : 36)
      expect(open.hit[0]).toBeGreaterThanOrEqual(coarse ? 44 : 36)

      await page.evaluate(`document.querySelector('.mini-composer__suggestions-head button').click()`)
      expect(await state()).toMatchObject({ open: false, expanded: "false", value: "$", focused: true })
      await page.evaluate(`document.querySelector(${JSON.stringify(field)}).click()`)
      expect((await state()).open).toBe(false)

      await type(page, field, "$s")
      await wait(page, `document.querySelector('.mini-composer__mount .mini-composer__suggestions') !== null`)
      await page.pressEscape()
      expect(await state()).toMatchObject({ open: false, value: "$s", focused: true })
      await page.evaluate(`document.querySelector(${JSON.stringify(field)}).click()`)
      expect((await state()).open).toBe(false)

      await type(page, field, "$sk")
      await wait(page, `document.querySelector('.mini-composer__mount .mini-composer__suggestions') !== null`)
      await page.evaluate(`document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, pointerType: 'touch' }))`)
      expect(await state()).toMatchObject({ open: false, value: "$sk" })
      await page.evaluate(`document.querySelector(${JSON.stringify(field)}).click()`)
      expect((await state()).open).toBe(false)

      await type(page, field, "$sk @rev")
      await wait(page, `document.querySelector('.mini-composer__mount .mini-composer__suggestions') !== null`)
      expect(await state()).toMatchObject({ open: true, value: "$sk @rev" })
    } finally { await page.close() }
  }
}, 60_000)

test("a failed file search leaves no stuck panel: Escape and Close dismiss it and the draft survives", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
    const field = ".mini-composer__mount textarea"
    const panel = () => page.evaluate(`(() => { const p = document.querySelector('.mini-composer__mount .mini-composer__suggestions'), f = document.querySelector(${JSON.stringify(field)}); return { open: p !== null, options: p?.querySelectorAll('[role="option"]').length ?? 0, status: p?.querySelector('[role="status"]')?.textContent ?? '', value: f.value, focused: document.activeElement === f } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, open: (decodeBoolean)(record["open"]), options: (decodeNumber)(record["options"]), status: (decodeString)(record["status"]), value: (decodeString)(record["value"]), focused: (decodeBoolean)(record["focused"]) } })
    for (const dismiss of ["escape", "close"] as const) {
      await type(page, field, "@fai")
      await wait(page, `document.querySelector('.mini-composer__mount .mini-composer__suggestions [role="status"]')?.textContent === 'No matching files in this workspace.'`)
      expect(await panel()).toMatchObject({ open: true, options: 0, status: "No matching files in this workspace.", value: "@fai" })
      await type(page, field, "@fail")
      await wait(page, `document.querySelector('.mini-composer__mount .mini-composer__suggestions [role="status"]')?.textContent === 'File search is unavailable'`)
      expect(await panel()).toMatchObject({ open: true, options: 0, status: "File search is unavailable", value: "@fail" })
      if (dismiss === "escape") await page.pressEscape()
      else await page.evaluate(`document.querySelector('.mini-composer__suggestions-head button').click()`)
      expect(await panel()).toMatchObject({ open: false, value: "@fail", focused: true })
      await Bun.sleep(320)
      expect((await panel()).open).toBe(false)
    }
  } finally { await page.close() }
}, 30_000)

const settled = (page: Page) => page.evaluate(`document.fonts.ready.then(() => Promise.all(document.getAnimations().filter(animation => animation.effect?.getComputedTiming().iterations !== Infinity).map(animation => animation.finished.catch(() => undefined)))).then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))`)
async function type(page: Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>, selector: string, text: string) {
  await page.evaluate(`(() => { const field = document.querySelector(${JSON.stringify(selector)}); field.focus(); field.value = ${JSON.stringify(text)}; field.setSelectionRange(field.value.length, field.value.length); field.dispatchEvent(new InputEvent('input', { bubbles: true })); })()`)
}
test("compact autocomplete dispatches its action, rejects arguments and attachments, and keeps later drafts on settlement", async () => {
  for (const width of [390, 1440]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.setReducedMotion(true)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html?compactGate=1`)
      await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
      await page.evaluate(`(() => { const field=document.querySelector('.mini-composer__mount textarea'); field.value='/comp'; field.focus(); field.setSelectionRange(5,5); field.dispatchEvent(new Event('input',{bubbles:true})); })()`)
      await wait(page, `[...document.querySelectorAll('.mini-composer__autocomplete [role="option"]')].some(option=>option.textContent.includes('compact'))`)
      await page.evaluate(`[...document.querySelectorAll('.mini-composer__autocomplete [role="option"]')].find(option=>option.textContent.includes('compact')).click()`)
      await page.evaluate(`document.querySelector('.mini-composer__mount [aria-label="Send prompt"]').click()`)
      await wait(page, `window.composerRequests().length === 1`)
      expect(await page.evaluate(`window.composerRequests().map(request=>request.operation)`)).toEqual(["session.compact"])
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount textarea').disabled`)).toBe(false)
      await page.evaluate(`window.composerSetDraft('ses_fixture','A newer draft'); window.composerResolveCompact()`)
      await wait(page, `!document.querySelector('.mini-composer__mount [aria-label="Send prompt"]').disabled`)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount textarea').value`)).toBe("A newer draft")

      await page.evaluate(`window.composerSetDraft('ses_fixture','/compact'); document.querySelector('.mini-composer__mount [aria-label="Send prompt"]').click()`)
      await wait(page, `window.composerRequests().length === 2`)
      await page.evaluate(`window.composerSetDraft('ses_other','Other Session draft'); window.composerSwitchSession(); window.composerResolveCompact()`)
      await wait(page, `document.querySelector('.mini-composer__mount textarea').value === 'Other Session draft'`)
      expect(await page.evaluate(`window.composerState().drafts.ses_other`)).toBe("Other Session draft")

      await page.evaluate(`window.composerSetDraft('ses_other','/compact extra'); document.querySelector('.mini-composer__mount [aria-label="Send prompt"]').click()`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__attachment-error') !== null`)
      expect(await page.evaluate(`window.composerRequests().length`)).toBe(2)
      await page.evaluate(`(() => { window.composerSetDraft('ses_other','/compact'); const files=new DataTransfer(); files.items.add(new File(['safe fixture'],'probe.txt',{type:'text/plain'})); const field=document.querySelector('.mini-composer__mount input[type="file"]'); field.files=files.files; field.dispatchEvent(new Event('change',{bubbles:true})); })()`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__attachment') !== null`)
      await page.evaluate(`document.querySelector('.mini-composer__mount [aria-label="Send prompt"]').click()`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__attachment-error')?.textContent.includes('Remove attachments')`)
      expect(await page.evaluate(`window.composerRequests().map(request=>request.operation)`)).toEqual(["session.compact", "session.compact"])
    } finally { await page.close() }
  }
}, 30_000)

test("a catalog the store dropped is requested again so the agent and model pickers re-enable", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    const pickersEnabled = `document.querySelector('.mini-composer__mount .model-control__trigger')?.disabled === false`
    await wait(page, pickersEnabled)
    await page.evaluate(`window.composerClearCatalogs()`)
    await wait(page, pickersEnabled)
  } finally { await page.close() }
}, 30_000)

test("failed catalogs explain disabled selectors and recover through Retry at phone and desktop widths", async () => {
  for (const width of [390, 1440]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
      await wait(page, `document.querySelector('.mini-composer__mount .model-control__trigger')?.disabled === false`)
      await page.evaluate(`window.composerFailCatalogs()`)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__catalog-status')?.textContent ?? ''`)).toContain("Catalog could not be loaded")
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount textarea').disabled`)).toBe(false)
      await page.evaluate(`document.querySelector('.mini-composer__mount [aria-label="Retry agent and model catalog"]').click()`)
      await wait(page, `document.querySelector('.mini-composer__mount .model-control__trigger')?.disabled === false`)
      if (width === 390) await page.evaluate(`document.querySelector('.composer__mobile-trigger').click()`)
      await openComposerModels(page, width === 390 ? '.composer__selection-sheet button[aria-label="Model"]' : undefined)
      await wait(page, `document.querySelector('.model-control__model') !== null`)
      await page.evaluate(`[...document.querySelectorAll('.model-control__model')].find(item => item.textContent.includes('GPT-6 Lite')).click()`)
      expect(await page.evaluate(`document.querySelector('.mini-composer__mount .model-control__name')?.textContent ?? ''`)).toBe("GPT-6 Lite")
      expect(await page.evaluate(`window.composerRequests().filter(item => item.operation === 'catalog.refresh').length`)).toBe(1)
    } finally { await page.close() }
  }
}, 30_000)

type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>
const stubViewport = (page: Page, height: number, offsetTop: number) => page.evaluate(`(() => {
  const stub = Object.assign(new EventTarget(), { height: ${height}, width: 390, offsetTop: ${offsetTop}, offsetLeft: 0, scale: 1, pageTop: ${offsetTop}, pageLeft: 0 })
  Object.defineProperty(window, 'visualViewport', { configurable: true, value: stub }); window.viewportStub = stub })()`)
const moveViewport = (page: Page, height: number, offsetTop: number) => page.evaluate(`(() => { Object.assign(window.viewportStub, { height: ${height}, offsetTop: ${offsetTop}, pageTop: ${offsetTop} }); window.viewportStub.dispatchEvent(new Event('resize')) })()`)
const frame = (page: Page, selector: string) => page.evaluate(`(async () => { const node=document.querySelector(${JSON.stringify(selector)}),dialog=node.closest('dialog'),surface=dialog?.querySelector('.overlay__surface')??node;await Promise.all(surface.getAnimations().map(animation=>animation.finished));const rect=surface.getBoundingClientRect();return {top:rect.top,bottom:rect.bottom,left:rect.left,right:rect.right,modal:(dialog??node).getAttribute('aria-modal'),role:dialog?.matches(':modal')?'dialog':node.getAttribute('role')} })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]), left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), modal: (decodeNullable(decodeString))(record["modal"]), role: (decodeNullable(decodeString))(record["role"]) } })

test("phone agent and model sheets fit the viewport, contain focus, and Escape closes only the innermost sheet", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.composer__mobile-trigger') !== null`)
    await page.evaluate(`document.querySelector('.composer__mobile-trigger').click()`)
    await wait(page, `document.querySelector('.composer__selection-sheet') !== null`)
    const selection = await frame(page, ".composer__selection-sheet")
    expect(selection).toMatchObject({ left: 0, right: 390, modal: "true" })
    expect(selection.bottom).toBeGreaterThanOrEqual(842)
    expect(selection.bottom).toBeLessThanOrEqual(846)
    expect(selection.bottom - selection.top).toBeLessThan(844)
    expect(selection.top).toBeGreaterThan(0)
    for (let index = 0; index < 8; index++) {
      await page.pressKey("Tab", "Tab", 9)
      expect(await page.evaluate(`document.querySelector('.composer__selection-sheet').closest('dialog').contains(document.activeElement)`)).toBe(true)
    }
    await page.evaluate(`document.querySelector('.composer__selection-sheet button[aria-label="Agent"]').click()`)
    await wait(page, `document.querySelector('.mini-picker__surface--sheet [role="option"]') !== null`)
    const agent = await frame(page, ".mini-picker__surface--sheet")
    expect(agent).toMatchObject({ left: 0, right: 390, modal: "true", role: "dialog" })
    expect(agent.bottom).toBeGreaterThanOrEqual(842)
    expect(agent.bottom).toBeLessThanOrEqual(846)
    expect(agent.bottom - agent.top).toBeLessThan(844)
    expect(await page.evaluate(`document.activeElement?.getAttribute('role')`)).toBe("listbox")
    const agentRows = await page.evaluate(`(() => { const dialog=document.querySelector('.mini-picker__surface--sheet').closest('dialog'),sheet=dialog.querySelector('.overlay__surface').getBoundingClientRect(),heading=dialog.querySelector('.overlay__head').getBoundingClientRect();const rows=[...dialog.querySelectorAll('[role="option"]')].map(row=>row.getBoundingClientRect().height);return {headingGap:heading.top-sheet.top,headingHeight:heading.height,rows} })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, headingGap: (decodeNumber)(record["headingGap"]), headingHeight: (decodeNumber)(record["headingHeight"]), rows: (decodeArray(decodeNumber))(record["rows"]) } })
    expect(agentRows.headingGap, JSON.stringify(agentRows)).toBeGreaterThanOrEqual(0)
    expect(agentRows.headingGap, JSON.stringify(agentRows)).toBeLessThanOrEqual(21)
    expect(agentRows.headingHeight, JSON.stringify(agentRows)).toBeGreaterThanOrEqual(44)
    expect(agentRows.rows.length, JSON.stringify(agentRows)).toBeGreaterThan(0)
    expect(agentRows.rows.every((height) => height >= 44 && height <= 56), JSON.stringify(agentRows)).toBe(true)
    for (let index = 0; index < 8; index++) {
      await page.pressKey("Tab", "Tab", 9)
      expect(await page.evaluate(`document.querySelector('.mini-picker__surface--sheet').closest('dialog').contains(document.activeElement)`)).toBe(true)
    }
    await page.pressEscape()
    await wait(page, `document.querySelector('.mini-picker__surface') === null`)
    expect(await page.evaluate(`document.querySelector('.composer__selection-sheet') !== null`)).toBe(true)
    expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label')`)).toBe("Agent")
    await page.evaluate(`document.querySelector('.composer__selection-sheet button[aria-label="Model"]').click()`)
    await wait(page, `document.querySelector('.model-control__surface') !== null`)
    const model = await frame(page, ".model-control__surface")
    expect(model).toMatchObject({ left: 0, right: 390, modal: "true", role: "dialog" })
    expect(model.bottom).toBeGreaterThanOrEqual(842)
    expect(model.bottom).toBeLessThanOrEqual(846)
    expect(model.bottom - model.top).toBeLessThanOrEqual(844)
    expect(await page.evaluate(`document.activeElement === document.querySelector('input[aria-label="Search models"]')`)).toBe(true)
    await page.pressEscape()
    await wait(page, `document.querySelector('.model-control__surface') === null`)
    expect(await page.evaluate(`document.querySelector('.composer__selection-sheet')?.closest('dialog')?.matches(':modal')===true`)).toBe(true)
    expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label')`)).toBe("Model")
    await page.pressEscape()
    await wait(page, `document.querySelector('.composer__selection-sheet') === null`)
    expect(await page.evaluate(`document.querySelector('.composer__selection-sheet') === null`)).toBe(true)
    expect(await page.evaluate(`document.activeElement?.className`)).toBe("composer__mobile-trigger")
  } finally { await page.close() }
}, 30_000)

test("phone sheets follow a shrunken visual viewport so the search field and list stay above the keyboard (stubbed VisualViewport, not a real on-screen keyboard)", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.composer__mobile-trigger') !== null`)
    await stubViewport(page, 844, 0)
    await page.evaluate(`document.querySelector('.composer__mobile-trigger').click()`)
    await wait(page, `document.querySelector('.composer__selection-sheet') !== null`)
    await openComposerModels(page, '.composer__selection-sheet button[aria-label="Model"]')
    expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label')`)).toBe("Search models")
    await moveViewport(page, 380, 120)
    await wait(page, `Math.abs(document.querySelector('.model-control__surface').closest('dialog').querySelector('.overlay__surface').getBoundingClientRect().bottom - 500) <= 2`)
    const read = () => page.evaluate(`(() => {const dialog=document.querySelector('.model-control__surface').closest('dialog'),surface=dialog.querySelector('.overlay__surface').getBoundingClientRect(),search=dialog.querySelector('.mini-picker__search').getBoundingClientRect(),heading=dialog.querySelector('.overlay__head').getBoundingClientRect(),list=dialog.querySelector('.mini-picker__list'),sheet=document.querySelector('.composer__selection-sheet').closest('dialog').querySelector('.overlay__surface').getBoundingClientRect(),rows=[...dialog.querySelectorAll('[role="option"]')].map(row=>row.getBoundingClientRect().height);return {top:surface.top,bottom:surface.bottom,searchTop:search.top,searchBottom:search.bottom,headingTop:heading.top,listBottom:list.getBoundingClientRect().bottom,listScrolls:list.scrollHeight>list.clientHeight+1,sheetTop:sheet.top,sheetBottom:sheet.bottom,row:rows.length===0?0:Math.max(...rows)} })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]), searchTop: (decodeNumber)(record["searchTop"]), searchBottom: (decodeNumber)(record["searchBottom"]), headingTop: (decodeNumber)(record["headingTop"]), listBottom: (decodeNumber)(record["listBottom"]), listScrolls: (decodeBoolean)(record["listScrolls"]), sheetTop: (decodeNumber)(record["sheetTop"]), sheetBottom: (decodeNumber)(record["sheetBottom"]), row: (decodeNumber)(record["row"]) } })
    const keyboard = await read()
    expect(Math.abs(keyboard.bottom - 500)).toBeLessThanOrEqual(2)
    expect(keyboard.bottom - keyboard.top).toBeLessThanOrEqual(382)
    expect(keyboard.headingTop - keyboard.top).toBeGreaterThanOrEqual(0)
    expect(keyboard.headingTop - keyboard.top).toBeLessThanOrEqual(21)
    expect(Math.abs(keyboard.sheetBottom - 500)).toBeLessThanOrEqual(2)
    expect(keyboard.sheetBottom - keyboard.sheetTop).toBeLessThan(380)
    expect(keyboard.searchTop).toBeGreaterThanOrEqual(keyboard.top - 1)
    expect(keyboard.searchBottom).toBeLessThanOrEqual(keyboard.bottom + 1)
    expect(keyboard.listBottom).toBeLessThanOrEqual(keyboard.bottom + 1)
    expect(keyboard.listScrolls).toBe(true)
    expect(keyboard.row).toBeGreaterThan(0)
    expect(keyboard.row).toBeLessThanOrEqual(56)
    await page.evaluate(`document.querySelector('.model-control__surface .mini-picker__list').scrollTop = 200`)
    await moveViewport(page, 300, 0)
    await wait(page, `Math.abs(document.querySelector('.model-control__surface').closest('dialog').querySelector('.overlay__surface').getBoundingClientRect().bottom - 300) <= 2`)
    const shrunk = await read()
    expect(Math.abs(shrunk.bottom - 300)).toBeLessThanOrEqual(2)
    expect(shrunk.headingTop - shrunk.top).toBeGreaterThanOrEqual(0)
    expect(shrunk.headingTop - shrunk.top).toBeLessThanOrEqual(21)
    expect(shrunk.listScrolls).toBe(true)
    await moveViewport(page, 844, 0)
    await wait(page, `Math.abs(document.querySelector('.model-control__surface').closest('dialog').querySelector('.overlay__surface').getBoundingClientRect().bottom - 844) <= 2`)
    const restored = await read()
    expect(Math.abs(restored.bottom - 844)).toBeLessThanOrEqual(2)
    expect(restored.bottom - restored.top).toBeLessThanOrEqual(844)
    expect(restored.sheetBottom - restored.sheetTop).toBeLessThan(844)
  } finally { await page.close() }
}, 30_000)

test("a phone picker closes with its exit motion, survives a breakpoint change while closing, and reopens cleanly", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.new-session-composer button[aria-label="Repository"]') !== null`)
    await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="Repository"]').click()`)
    await wait(page, `document.querySelector('.mini-picker__surface--sheet') !== null`)
    const repository = await frame(page, ".mini-picker__surface--sheet")
    expect(repository).toMatchObject({ left: 0, right: 390 })
    expect(repository.bottom).toBeGreaterThanOrEqual(842)
    expect(repository.bottom).toBeLessThanOrEqual(846)
    expect(repository.top).toBeGreaterThan(0)
    expect(repository.bottom - repository.top).toBeLessThan(844)
    await page.pressEscape()
    expect(await page.evaluate(`(()=>{const dialog=document.querySelector('.mini-picker__surface').closest('dialog');return dialog.hasAttribute('data-closing')&&dialog.inert&&!dialog.open})()`)).toBe(true)
    await page.setViewport(1024, 768)
    await wait(page, `document.querySelector('.mini-picker__surface') === null && document.querySelector('.mini-picker__scrim') === null`)
    await page.evaluate(`(() => { const trigger = document.querySelector('.new-session-composer button[aria-label="Repository"]'); trigger.focus(); trigger.click() })()`)
    await wait(page, `document.querySelector('.mini-picker__surface [role="option"]') !== null`)
    expect(await page.evaluate(`document.querySelector('.mini-picker__surface--sheet') === null && document.querySelector('.mini-picker__surface--closing') === null && document.querySelector('.mini-picker__surface').getAttribute('aria-modal') === null`)).toBe(true)
    await page.pressEscape()
    await wait(page, `document.querySelector('.mini-picker__surface') === null`)
    await page.setReducedMotion(true)
    await page.setViewport(390, 844)
    await wait(page, `matchMedia('(max-width: 767px)').matches`)
    await Bun.sleep(150)
    await page.evaluate(`document.querySelector('.new-session-composer button[aria-label="Repository"]').click()`)
    await wait(page, `document.querySelector('.mini-picker__surface--sheet') !== null`)
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('.mini-picker__surface') === null`)).toBe(true)
    expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label')`)).toBe("Repository")
  } finally { await page.close() }
}, 30_000)

test("phone suggestions grow past 40% of a keyboard-sized visual viewport yet stay inside it and above the field", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 844)
    await page.setCoarsePointer(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/composer-fixture.html`)
    await wait(page, `document.querySelector('.mini-composer__mount textarea') !== null`)
    const rowBottom = await page.evaluate(`(() => { const mount = document.querySelector('.mini-composer__mount'); mount.style.paddingTop = (800 - mount.querySelector('.composer__row').getBoundingClientRect().bottom) + 'px'; return mount.querySelector('.composer__row').getBoundingClientRect().bottom })()`, decodeNumber)
    const height = 400
    const offsetTop = Math.max(0, Math.ceil(rowBottom) + 4 - height)
    await stubViewport(page, height, offsetTop)
    await type(page, ".mini-composer__mount textarea", "$")
    await wait(page, `document.querySelectorAll('.mini-composer__mount [role="option"]').length === 66`)
    const read = async () => {
      await wait(page, `document.querySelector('.mini-composer__suggestions').getAnimations().every(animation => animation.playState === 'finished' || animation.playState === 'idle')`)
      return page.evaluate(`(() => { const panel = document.querySelector('.mini-composer__suggestions').getBoundingClientRect(); return { top: panel.top, bottom: panel.bottom, height: panel.height, fieldTop: document.querySelector('.mini-composer__mount textarea').getBoundingClientRect().top, rowBottom: document.querySelector('.mini-composer__mount .composer__row').getBoundingClientRect().bottom } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), bottom: (decodeNumber)(record["bottom"]), height: (decodeNumber)(record["height"]), fieldTop: (decodeNumber)(record["fieldTop"]), rowBottom: (decodeNumber)(record["rowBottom"]) } })
    }
    const open = await read()
    const expected = Math.floor(Math.max(54, Math.min(height * 0.75, open.fieldTop - offsetTop - 8)))
    expect(open.top).toBeGreaterThanOrEqual(offsetTop - 1)
    expect(open.bottom).toBeLessThanOrEqual(open.fieldTop + 1)
    expect(open.rowBottom).toBeLessThanOrEqual(offsetTop + height + 5)
    expect(Math.abs(open.height - expected)).toBeLessThanOrEqual(1)
    expect(open.height).toBeGreaterThan(height * 0.4)
    await moveViewport(page, 250, offsetTop + 150)
    await wait(page, `document.querySelector('.mini-composer__suggestions').getBoundingClientRect().height < ${open.height - 1}`)
    const shrunk = await read()
    expect(shrunk.top).toBeGreaterThanOrEqual(offsetTop + 150 - 1)
    expect(shrunk.height).toBeLessThanOrEqual(Math.max(54, 250 * 0.75) + 1)
    await page.evaluate(`document.querySelector('.mini-composer__mount [role="option"]').click()`)
    await moveViewport(page, height, offsetTop)
    await type(page, ".mini-composer__mount textarea", "one\ntwo\nthree\nfour\nfive\n$")
    await wait(page, `document.querySelector('.mini-composer__suggestions') !== null`)
    const grown = await read()
    expect(grown.top).toBeGreaterThanOrEqual(offsetTop - 1)
    expect(grown.bottom).toBeLessThanOrEqual(grown.fieldTop + 1)
    await page.pressKey("ArrowUp", "ArrowUp", 38)
    expect(await page.evaluate(`(() => { const list = document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]'), option = document.getElementById('composer-option-65'), a = option.getBoundingClientRect(), b = list.getBoundingClientRect(); return a.top >= b.top - 1 && a.bottom <= b.bottom + 1 })()`)).toBe(true)
    await type(page, ".mini-composer__mount textarea", "$s")
    await wait(page, `document.querySelectorAll('.mini-composer__mount [role="option"]').length > 0`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount [role="listbox"][aria-label="Suggestions"]').scrollTop`)).toBe(0)
  } finally { await page.close() }
}, 30_000)

async function openComposerModels(page: Page, chip = '.mini-composer__mount button[aria-label="Model"]') {
  await page.evaluate(`document.querySelector(${JSON.stringify(chip)}).click()`)
  await wait(page, `document.activeElement === document.querySelector('input[aria-label="Search models"]')`)
}

async function openComposerModelSettings(page: Page, chip?: string) {
  await openComposerModels(page, chip)
  await page.evaluate(`document.querySelector('button[aria-label="Model settings"]').click()`)
  await wait(page, `!document.querySelector('input[aria-label="Search models"]') && document.querySelector('.model-control__switch')?.getClientRects().length > 0`)
}

async function wait(page: Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>, expression: string) {
  for (let index = 0; index < 50; index++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(100)
  }
  throw new Error(`Timed out: ${expression}`)
}
const transitionsSettled = `document.getAnimations().every(animation => !(animation instanceof CSSTransition) || animation.playState === 'finished')`
async function ready() { return fetch(`http://127.0.0.1:${port}/verify/composer-fixture.html`).then((response) => response.ok, () => false) }

function contrast(foreground: string, background: string) {
  const luminance = (color: string) => {
    const channels = color.match(/[\d.]+/g)?.slice(0, 3).map(Number) ?? []
    if (channels.length !== 3) throw new Error(`Unsupported color: ${color}`)
    return channels.map((channel) => channel / 255).map((channel) => channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4)
      .reduce((total, channel, index) => total + channel * [0.2126, 0.7152, 0.0722][index]!, 0)
  }
  const values = [luminance(foreground), luminance(background)].sort((a, b) => b - a)
  return (values[0]! + 0.05) / (values[1]! + 0.05)
}
