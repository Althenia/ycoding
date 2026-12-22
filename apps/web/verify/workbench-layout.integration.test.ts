import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { decodeRecord, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const captures = process.env.YCODING_WORKBENCH_CAPTURE_DIR
const profile = mkdtempSync(join(tmpdir(), "ycoding-workbench-profile-"))
let port = 0
let server: ReturnType<typeof Bun.spawn>
beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 100; i++) { if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break; await Bun.sleep(100) }
}, 30_000)
afterAll(async () => { server?.kill(); if (server) await server.exited; rmSync(profile, { recursive: true, force: true }) })

const until = async (page: Page, expression: string, label: string, timeout = 20_000) => {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}
type Rect = { x: number; y: number; width: number; height: number }
const decodeRect = (value: unknown): Rect => {
  const record = decodeRecord(value)
  return { x: Number(record.x), y: Number(record.y), width: Number(record.width), height: Number(record.height) }
}
const rect = (page: Page, selector: string) => page.evaluate(`(() => { const b = document.querySelector('${selector}').getBoundingClientRect(); return { x: b.x, y: b.y, width: b.width, height: b.height } })()`, decodeRect)
const near = (actual: Rect, expected: Rect) => {
  for (const key of ["x", "y", "width", "height"] as const) expect(Math.abs(actual[key] - expected[key])).toBeLessThanOrEqual(1)
}
const settle = (page: Page) => page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))).then(() => Promise.allSettled(document.getAnimations().filter(a => a.effect.getTiming().iterations === 1).map(a => a.finished))).then(() => true)`)
const open = async (browser: Awaited<ReturnType<typeof launchBrowser>>, width: number, height = 900) => {
  const page = await browser.openPage()
  const phone = width < 768
  if (phone) await page.setMobileViewport(width, height === 900 ? 844 : height)
  if (!phone) await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-${phone ? 390 : 1440}&sessionView=focus&details=folded&theme=dark&workbench=keep`)
  await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] .transcript-message')`, "focus transcript")
  await settle(page)
  return page
}
const drag = async (page: Page, from: { x: number; y: number }, to: { x: number; y: number }, release = true) => {
  await page.mouse("mouseMoved", from.x, from.y)
  await page.mouse("mousePressed", from.x, from.y)
  for (let step = 1; step <= 6; step++) await page.mouse("mouseMoved", from.x + (to.x - from.x) * step / 6, from.y + (to.y - from.y) * step / 6, true)
  if (release) await page.mouse("mouseReleased", to.x, to.y)
  await settle(page)
}
const handle = async (page: Page, panel: string, name: string) => {
  const box = await rect(page, `#reader-${panel} [data-resize="${name}"]`)
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 }
}
const command = async (page: Page, panel: string, label: string) => {
  await page.evaluate(`document.querySelector('#reader-${panel} .reader-panel__menu-button').click()`)
  await until(page, `!!Array.from(document.querySelectorAll('#reader-${panel} [role="menuitem"]')).find(item => item.textContent === '${label}')`, label)
  await page.evaluate(`Array.from(document.querySelectorAll('#reader-${panel} [role="menuitem"]')).find(item => item.textContent === '${label}').click()`)
  await settle(page)
}
const stored = (page: Page) => page.evaluate(`JSON.stringify(Object.fromEntries(Object.keys(localStorage).filter(key => key.startsWith('ycoding.workbench')).map(key => [key, JSON.parse(localStorage.getItem(key))])))`)
const capture = async (page: Page, name: string) => { if (captures) await Bun.write(`${captures}/${name}.png`, Buffer.from(await page.screenshot(), "base64")) }

test("the workbench docks, floats, resizes and restores its panels through a closed tab and a restarted browser", async () => {
  let browser = await launchBrowser(chrome, 1440, 900, { profile })
  let page = await open(browser, 1440)
  await page.evaluate(`localStorage.setItem('ycoding.unrelated-draft', 'kept')`)
  await page.evaluate(`document.querySelector('[aria-controls="reader-sessions"]').click()`)
  await until(page, `document.querySelector('#reader-sessions')?.dataset.edge === 'left'`, "Sessions docked left")
  const bar = await rect(page, "#reader-sessions .reader-panel__bar")
  const work = await rect(page, ".workspace__main")
  const start = { x: bar.x + 40, y: bar.y + bar.height / 2 }
  const middle = { x: work.x + work.width / 2, y: work.y + 140 }
  await drag(page, start, middle, false)
  expect(await page.evaluate(`document.querySelector('.reader-drop')?.dataset.target`)).toBe("float")
  await capture(page, "drop-preview-float")
  await page.mouse("mouseReleased", middle.x, middle.y)
  await settle(page)
  expect(await page.evaluate(`document.querySelector('#reader-sessions').dataset.mode`)).toBe("floating")
  expect(await page.evaluate(`!document.querySelector('.reader-drop')`)).toBe(true)

  const floated = await rect(page, "#reader-sessions")
  const resize = async (name: string, dx: number, dy: number) => {
    const before = await rect(page, "#reader-sessions")
    const at = await handle(page, "sessions", name)
    await drag(page, at, { x: at.x + dx, y: at.y + dy })
    const after = await rect(page, "#reader-sessions")
    const west = name.includes("w"), north = name.startsWith("n")
    const horizontal = name.includes("e") || west, vertical = name.includes("n") || name.includes("s")
    near(after, {
      x: before.x + (west ? dx : 0), y: before.y + (north ? dy : 0),
      width: before.width + (horizontal ? west ? -dx : dx : 0), height: before.height + (vertical ? north ? -dy : dy : 0),
    })
  }
  await resize("e", 40, 0)
  await resize("w", -30, 0)
  await resize("s", 0, 30)
  await resize("n", 0, -20)
  await resize("se", -20, -20)
  await resize("nw", 25, 25)
  await resize("ne", 15, -15)
  await resize("sw", -15, 15)
  expect((await rect(page, "#reader-sessions")).width).not.toBe(floated.width)

  const beforeCancel = await rect(page, "#reader-sessions")
  const grip = await rect(page, "#reader-sessions .reader-panel__bar")
  await drag(page, { x: grip.x + 40, y: grip.y + grip.height / 2 }, { x: work.x + 4, y: work.y + work.height / 2 }, false)
  expect(await page.evaluate(`document.querySelector('.reader-drop')?.dataset.target`)).toBe("left")
  await page.pressEscape()
  await page.mouse("mouseReleased", work.x + 4, work.y + work.height / 2)
  await settle(page)
  near(await rect(page, "#reader-sessions"), beforeCancel)
  expect(await page.evaluate(`document.querySelector('#reader-sessions').dataset.mode`)).toBe("floating")

  await page.evaluate(`document.querySelector('#reader-sessions .reader-panel__grip').focus()`)
  await page.pressKey("ArrowRight", "ArrowRight", 39)
  await page.pressKey("ArrowDown", "ArrowDown", 40, undefined, 8)
  const keyed = await rect(page, "#reader-sessions")
  near(keyed, { ...beforeCancel, x: beforeCancel.x + 16, height: beforeCancel.height + 16 })

  await page.evaluate(`document.querySelector('[aria-controls="reader-changes"]').click()`)
  await until(page, `!!document.querySelector('#reader-changes .reader-panel__bar')`, "Changes panel")
  const changesBar = await rect(page, "#reader-changes .reader-panel__bar")
  await drag(page, { x: changesBar.x + 40, y: changesBar.y + changesBar.height / 2 }, { x: work.x + work.width / 2, y: work.y + work.height - 4 }, false)
  expect(await page.evaluate(`document.querySelector('.reader-drop')?.dataset.target`)).toBe("bottom")
  await page.mouse("mouseReleased", work.x + work.width / 2, work.y + work.height - 4)
  await settle(page)
  expect(await page.evaluate(`document.querySelector('#reader-changes').dataset.edge`)).toBe("bottom")
  const bottom = await rect(page, "#reader-changes")
  const dividerBox = await rect(page, '#reader-changes [data-resize="divider"]')
  const divider = { x: dividerBox.x + 40, y: dividerBox.y + dividerBox.height / 2 }
  await drag(page, divider, { x: divider.x, y: divider.y - 60 })
  expect(Math.abs((await rect(page, "#reader-changes")).height - (bottom.height + 60))).toBeLessThanOrEqual(1)
  expect(await page.evaluate(`(() => { const composer = document.querySelector('.composer__input').getBoundingClientRect(); const hit = document.elementFromPoint(composer.x + 8, composer.y + composer.height / 2); return !!hit?.closest('.composer') })()`)).toBe(true)

  await command(page, "changes", "Dock right")
  expect(await page.evaluate(`document.querySelector('#reader-changes').dataset.edge`)).toBe("right")
  await command(page, "changes", "Expand to work area")
  near(await rect(page, "#reader-changes"), await rect(page, ".reader-workarea"))
  await command(page, "changes", "Restore size")
  await command(page, "changes", "Collapse panel")
  expect(await page.evaluate(`document.querySelector('#reader-changes').dataset.collapsed === 'true' && document.querySelector('#reader-changes .reader-panel__body').hidden`)).toBe(true)
  await command(page, "changes", "Expand panel")
  await page.evaluate(`document.querySelector('#focus-tab-Context').click()`)
  await settle(page)
  await capture(page, "wide-arranged")

  const sessions = await rect(page, "#reader-sessions")
  const changes = await rect(page, "#reader-changes")
  const saved = await stored(page)
  expect(saved).toContain('"version":1')
  await page.close()

  page = await open(browser, 1440)
  await until(page, `!!document.querySelector('#reader-sessions') && !!document.querySelector('#reader-changes')`, "panels restored in a new tab")
  await settle(page)
  near(await rect(page, "#reader-sessions"), sessions)
  near(await rect(page, "#reader-changes"), changes)
  expect(await page.evaluate(`document.querySelector('#focus-tab-Context').getAttribute('aria-selected')`)).toBe("true")
  await page.close()
  await browser.close()

  browser = await launchBrowser(chrome, 1440, 900, { profile })
  page = await open(browser, 1440)
  await until(page, `!!document.querySelector('#reader-sessions') && !!document.querySelector('#reader-changes')`, "panels restored after browser restart")
  await settle(page)
  near(await rect(page, "#reader-sessions"), sessions)
  near(await rect(page, "#reader-changes"), changes)
  await page.close()

  page = await open(browser, 390)
  await page.evaluate(`document.querySelector('.reader-switch__menu').click()`)
  await page.evaluate(`document.querySelector('[aria-controls="reader-sessions"]').click()`)
  await until(page, `!!document.querySelector('.reader-sheet .reader-sheet__grip')`, "phone sheet")
  await settle(page)
  const sheet = await rect(page, ".reader-sheet .overlay__surface")
  expect(sheet.width).toBe(390)
  await page.evaluate(`document.querySelector('.reader-sheet .reader-sheet__grip').focus()`)
  await page.pressKey("ArrowUp", "ArrowUp", 38)
  await settle(page)
  expect((await rect(page, ".reader-sheet .overlay__surface")).height).toBeGreaterThan(sheet.height)
  await page.evaluate(`document.querySelector('.reader-sheet [aria-label="Expand Sessions sheet"]').click()`)
  await settle(page)
  expect(Math.round((await rect(page, ".reader-sheet .overlay__surface")).height)).toBeGreaterThan(780)
  await page.evaluate(`document.querySelector('.reader-sheet [aria-label="Collapse Sessions sheet"]').click()`)
  await settle(page)
  await capture(page, "phone-sheet")
  const phoneSaved = JSON.parse(String(await stored(page)))
  const wideSaved = JSON.parse(String(saved))
  const key = Object.keys(wideSaved)[0]!
  expect(phoneSaved[key].wide).toEqual(wideSaved[key].wide)
  expect(phoneSaved[key].compact.sessions.open.focus).toBe(true)
  await page.close()

  page = await open(browser, 1440)
  await until(page, `!!document.querySelector('#reader-sessions')`, "wide layout after phone")
  await settle(page)
  near(await rect(page, "#reader-sessions"), sessions)
  await page.evaluate(`Storage.prototype.setItem = function () { throw new DOMException('full', 'QuotaExceededError') }`)
  await command(page, "sessions", "Dock left")
  await until(page, `document.querySelector('.reader-layout-status')?.textContent === 'Layout changes will be lost when this window closes.'`, "save failure notice")
  await page.close()

  page = await open(browser, 1440)
  near(await rect(page, "#reader-sessions"), sessions)
  await command(page, "sessions", "Reset workbench layout")
  await until(page, `!document.querySelector('#reader-sessions') && !document.querySelector('#reader-changes')`, "reset closes panels")
  expect(await page.evaluate(`localStorage.getItem('ycoding.unrelated-draft')`)).toBe("kept")
  expect(await page.evaluate(`document.querySelector('.composer__input') !== null`)).toBe(true)
  await page.evaluate(`document.querySelector('[aria-controls="reader-sessions"]').click()`)
  await until(page, `document.querySelector('#reader-sessions')?.dataset.edge === 'left' && document.querySelector('#reader-sessions').dataset.mode === 'docked'`, "default after reset")

  await page.evaluate(`Object.keys(localStorage).filter(key => key.startsWith('ycoding.workbench')).forEach(key => localStorage.setItem(key, '{bad')); Storage.prototype.setItem = function () {}`)
  await page.close()
  page = await open(browser, 1440)
  await page.evaluate(`document.querySelector('[aria-controls="reader-sessions"]').click()`)
  await until(page, `!!document.querySelector('#reader-sessions')`, "panel after corrupt entry")
  await settle(page)
  const fallback = await rect(page, "#reader-sessions")
  expect(fallback.x >= 0 && fallback.y >= 0 && fallback.x + fallback.width <= 1440 && fallback.y + fallback.height <= 900).toBe(true)
  await page.close()

  page = await open(browser, 640, 480)
  await page.evaluate(`document.querySelector('.reader-switch__menu').click()`)
  await page.evaluate(`document.querySelector('[aria-controls="reader-changes"]').click()`)
  await until(page, `!!document.querySelector('.reader-sheet .reader-sheet__grip')`, "sheet at 640 × 480")
  await settle(page)
  const small = await rect(page, ".reader-sheet .overlay__surface")
  expect(small.x >= 0 && small.y >= 0 && small.x + small.width <= 640 && small.y + small.height <= 480).toBe(true)
  expect(await page.evaluate(`!!document.querySelector('.reader-sheet [aria-label="Expand Changes sheet"]')?.getClientRects().length`)).toBe(true)
  await page.close()
  await browser.close()
}, 180_000)

test("the Session companion moves like a workbench panel: docks right, floats, docks left, persists and closes on Escape (W173)", async () => {
  const browser = await launchBrowser(chrome, 1440, 900)
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1&sessionView=focus&theme=dark&workbench=keep`)
    await until(page, `!!document.querySelector('[data-key="team"]')`, "Team control")
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); document.querySelector('.fixture').style.height = '100dvh'`)
    await page.evaluate(`document.querySelector('[data-key="team"]').click()`)
    await until(page, `document.querySelector('#session-companion-panel')?.dataset.mode === 'docked' && document.querySelector('#session-companion-panel').dataset.edge === 'right'`, "companion docked right")
    await settle(page)
    await capture(page, "companion-docked-right")
    const docked = await rect(page, "#session-companion-panel")
    const work = await rect(page, ".workspace__main")
    const scroll = await rect(page, ".workspace__scroll")
    const maxDock = Math.floor(work.width * 0.45)
    expect(Math.round(docked.width)).toBe(Math.min(358, maxDock))
    expect(scroll.x + scroll.width).toBeLessThanOrEqual(docked.x + 1)
    expect(Math.abs(docked.x + docked.width - (work.x + work.width))).toBeLessThanOrEqual(1)
    const dividerKey = (key: "ArrowLeft" | "ArrowRight", times = 1) => page.evaluate(`(() => { const sep = document.querySelector('#session-companion-panel [data-resize="divider"]'); sep.focus(); for (let i = 0; i < ${times}; i++) sep.dispatchEvent(new KeyboardEvent('keydown', { key: ${JSON.stringify(key)}, bubbles: true })); })()`)
    await dividerKey("ArrowLeft", 1)
    await settle(page)
    expect(Math.round((await rect(page, "#session-companion-panel")).width)).toBe(Math.min(358 + 25, maxDock))
    await dividerKey("ArrowRight", 1)
    await settle(page)
    expect(Math.round((await rect(page, "#session-companion-panel")).width)).toBe(Math.min(358, maxDock))
    await dividerKey("ArrowRight", 10)
    await settle(page)
    expect(Math.round((await rect(page, "#session-companion-panel")).width)).toBe(304)
    await dividerKey("ArrowLeft", 20)
    await settle(page)
    expect(Math.round((await rect(page, "#session-companion-panel")).width)).toBe(maxDock)
    const narrow = await open(browser, 768, 900)
    try {
      await narrow.evaluate(`document.querySelector('[data-key="team"]').click()`)
      await until(narrow, `document.querySelector('#session-companion-panel')?.dataset.mode === 'docked'`, "narrow companion open")
      await settle(narrow)
      const narrowPanel = await rect(narrow, "#session-companion-panel")
      expect(await narrow.evaluate(`getComputedStyle(document.querySelector('#session-companion-panel')).position`)).toBe("absolute")
      expect(Math.round(narrowPanel.width)).toBe(394)
    } finally { await narrow.close() }
    const bar = await rect(page, "#session-companion-panel .reader-panel__bar")
    const middle = { x: work.x + work.width / 2, y: work.y + 160 }
    await drag(page, { x: bar.x + 60, y: bar.y + bar.height / 2 }, middle, false)
    expect(await page.evaluate(`document.querySelector('.reader-drop')?.dataset.target`)).toBe("float")
    await page.mouse("mouseReleased", middle.x, middle.y)
    await settle(page)
    expect(await page.evaluate(`document.querySelector('#session-companion-panel').dataset.mode`)).toBe("floating")
    await capture(page, "companion-floating")
    const floated = await rect(page, "#session-companion-panel")
    const corner = await rect(page, '#session-companion-panel [data-resize="se"]')
    await drag(page, { x: corner.x + corner.width / 2, y: corner.y + corner.height / 2 }, { x: corner.x + corner.width / 2 + 60, y: corner.y + corner.height / 2 + 40 })
    const resized = await rect(page, "#session-companion-panel")
    expect(Math.round(resized.width - floated.width)).toBe(60)
    expect(Math.round(resized.height - floated.height)).toBe(40)
    const moved = await rect(page, "#session-companion-panel .reader-panel__bar")
    await drag(page, { x: moved.x + 60, y: moved.y + moved.height / 2 }, { x: work.x + 12, y: work.y + 200 })
    expect(await page.evaluate(`[document.querySelector('#session-companion-panel').dataset.mode, document.querySelector('#session-companion-panel').dataset.edge].join()`)).toBe("docked,left")
    expect(await page.evaluate(`Object.keys(localStorage).filter(key => key.startsWith('ycoding.workbench')).map(key => JSON.parse(localStorage.getItem(key)).wide.companion?.edge).join()`)).toBe("left")
    await capture(page, "companion-docked-left")
    await page.evaluate(`document.querySelector('#session-companion-panel [role="tab"][aria-selected="true"]').focus()`)
    await page.pressEscape()
    await until(page, `!document.querySelector('#session-companion-panel') || document.querySelector('#session-companion-panel').inert`, "companion closed by Escape")
  } finally { await page.close(); await browser.close() }
}, 60_000)

test("Sessions dock flips side via direct header button, preserves grip and layout menu, persists across resize, and keeps phone full width", async () => {
  const flipProfile = mkdtempSync(join(tmpdir(), "ycoding-workbench-flip-"))
  const browser = await launchBrowser(chrome, 1363, 936, { profile: flipProfile })
  const page = await browser.openPage()
  try {
    await page.setViewport(1363, 936)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded&workbench=keep#screen/4`)
    await until(page, `!!document.querySelector('#session-companion-panel .quick-dock[data-screen="4"]')`, "Sessions dock open")
    await settle(page)
    const controls = await page.evaluate(`(() => {
      const bar = document.querySelector('#session-companion-panel .reader-panel__bar')
      const grip = bar?.querySelector('.reader-panel__grip')
      const menu = bar?.querySelector('.reader-panel__menu-button')
      const flip = bar?.querySelector('.reader-panel__flip')
      const close = bar?.querySelector('.reader-panel__collapse')
      return Boolean(grip && menu && flip && close && flip.compareDocumentPosition(close) & Node.DOCUMENT_POSITION_FOLLOWING)
    })()`)
    expect(controls).toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('#reader-sessions .reader-panel__flip, #reader-changes .reader-panel__flip').length`)).toBe(0)
    expect(await page.evaluate(`document.querySelector('#session-companion-panel').dataset.edge`)).toBe("right")
    await page.evaluate(`document.querySelector('#session-companion-panel .reader-panel__flip').click()`)
    await until(page, `document.querySelector('#session-companion-panel').dataset.edge === 'left'`, "Sessions dock flipped left")
    await settle(page)
    expect(await page.evaluate(`Object.keys(localStorage).filter(key => key.startsWith('ycoding.workbench')).map(key => JSON.parse(localStorage.getItem(key)).wide.companion?.edge).join()`)).toBe("left")

    await page.setViewport(950, 816)
    await settle(page)
    expect(await page.evaluate(`document.querySelector('#session-companion-panel').dataset.edge`)).toBe("left")
    await page.evaluate(`document.querySelector('#session-companion-panel .reader-panel__flip').click()`)
    await until(page, `document.querySelector('#session-companion-panel').dataset.edge === 'right'`, "Sessions dock flipped right at tablet")
    await settle(page)
    expect(await page.evaluate(`Object.keys(localStorage).filter(key => key.startsWith('ycoding.workbench')).map(key => JSON.parse(localStorage.getItem(key)).wide.companion?.edge).join()`)).toBe("right")

    await page.setMobileViewport(375, 812)
    await settle(page)
    await until(page, `!!document.querySelector('#session-companion-panel .quick-dock[data-screen="4"] header button[aria-label^="Move panel to "]')`, "phone Sessions dock flip button")
    const phoneBox = await rect(page, "#session-companion-panel")
    expect(Math.abs(phoneBox.width - 375)).toBeLessThanOrEqual(1)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= window.innerWidth + 1`)).toBe(true)
    const phoneOrder = await page.evaluate(`(() => {
      const header = document.querySelector('#session-companion-panel .quick-dock[data-screen="4"] header')
      const flip = header?.querySelector('button[aria-label^="Move panel to "]')
      const close = header?.querySelector('button[aria-label="Close Sessions"]')
      return Boolean(flip && close && flip.compareDocumentPosition(close) & Node.DOCUMENT_POSITION_FOLLOWING)
    })()`)
    expect(phoneOrder).toBe(true)
    expect(await page.evaluate(`document.querySelector('#session-companion-panel .quick-dock').dataset.dockSide`)).toBe("right")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel .quick-dock__status')?.textContent?.trim() ?? ''`)).toBe("Panel side set to right")

    await page.evaluate(`document.querySelector('#session-companion-panel .quick-dock header button[aria-label="Move panel to left side"]').click()`)
    await until(page, `document.querySelector('#session-companion-panel .quick-dock').dataset.dockSide === 'left'`, "phone flipped to left")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel .quick-dock__status')?.textContent?.trim() ?? ''`)).toBe("Panel side set to left")

    await page.setViewport(1363, 936)
    await settle(page)
    await until(page, `document.querySelector('#session-companion-panel')?.dataset.edge === 'left'`, "wide persisted left after phone flip")

    await page.setMobileViewport(375, 812)
    await settle(page)
    await until(page, `document.querySelector('#session-companion-panel .quick-dock').dataset.dockSide === 'left'`, "phone retained left after resize")
    await page.evaluate(`document.querySelector('#session-companion-panel .quick-dock header button[aria-label="Move panel to right side"]').click()`)
    await until(page, `document.querySelector('#session-companion-panel .quick-dock').dataset.dockSide === 'right'`, "phone flipped back to right")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel .quick-dock__status')?.textContent?.trim() ?? ''`)).toBe("Panel side set to right")

    await page.setViewport(1363, 936)
    await settle(page)
    await until(page, `document.querySelector('#session-companion-panel')?.dataset.edge === 'right'`, "wide persisted right after phone flip")
  } finally { await page.close(); await browser.close(); rmSync(flipProfile, { recursive: true, force: true }) }
}, 60_000)
