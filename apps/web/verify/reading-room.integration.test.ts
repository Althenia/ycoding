import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, type Page } from "./cdp"

const port = 4828
const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 100; i++) { if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break; await Bun.sleep(100) }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const until = async (page: Page, expression: string, label: string) => {
  for (let attempt = 0; attempt < 480; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const open = async (width: number, mode = "focus") => {
  const page = await browser.openPage()
  const phone = width < 768
  if (phone) await page.setMobileViewport(width, 844)
  if (!phone) await page.setViewport(width, 1000)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=reading-room-${phone ? 390 : 1440}&sessionView=${mode}&details=folded&theme=dark`)
  await until(page, `!!document.querySelector('.conversation-pane[data-session-view="${mode}"] :is(.transcript-message, .swimlanes__card)')`, mode)
  return page
}

const settle = (page: Page) => page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))).then(() => Promise.allSettled(document.getAnimations().filter(a => a.effect.getTiming().iterations === 1).map(a => a.finished))).then(() => true)`)
const click = (page: Page, selector: string) => page.evaluate(`document.querySelector('${selector}').click()`)
const centered = async (page: Page) => {
  await settle(page)
  expect(await page.evaluate(`(() => {
    const box = s => document.querySelector(s)?.getBoundingClientRect()
    const left = box('#reader-sessions')?.right ?? 0, right = box('#reader-changes')?.left ?? innerWidth
    const lane = box('.conversation-pane'), composer = box('.composer--footer .composer__body')
    return [lane, composer].every(b => b && Math.abs(b.left + b.right - left - right) < 22 && b.left >= left && b.right <= right && b.width <= 840)
  })()`)).toBe(true)
}

test("Reading Room recenters between independent closed panels and keeps the real receipt below the prompt", async () => {
  const page = await open(1600)
  try {
    expect(await page.evaluate(`document.querySelectorAll('.reader-switch button[aria-expanded="false"]').length`)).toBe(2)
    await centered(page)
    expect(await page.evaluate(`document.querySelector('.composer__input').placeholder === 'Ask YCoding…' && !document.querySelector('.transcript-activity__live')`)).toBe(true)
    const visible = `document.querySelector('.transcript-message__prompt')?.getBoundingClientRect().top > document.querySelector('.top-bar').getBoundingClientRect().bottom`
    const jump = '.transcript-navigation__controls [aria-label="Jump to top"]'
    await until(page, `${visible} || !!document.querySelector('${jump}')`, "visible prompt or Jump to top control")
    if (!await page.evaluate(visible)) await click(page, jump)
    await until(page, visible, "visible YOU label")
    expect(await page.evaluate(`(() => {
      const row = document.querySelector('.transcript-message--user'), bubble = row.querySelector('.transcript-message__bubble'), receipt = row.querySelector('.transcript-message__receipt')
      return bubble.querySelector('.transcript-message__prompt')?.textContent === 'YOU' && !!receipt.querySelector('svg') && receipt.getBoundingClientRect().top >= bubble.getBoundingClientRect().bottom && Math.abs(receipt.getBoundingClientRect().right - bubble.getBoundingClientRect().right) < 16 && bubble.getBoundingClientRect().left > row.parentElement.getBoundingClientRect().left + 40
    })()`)).toBe(true)
    await click(page, '[aria-controls="reader-sessions"]')
    await until(page, `!!document.querySelector('#reader-sessions .session-row')`, "Session results")
    await centered(page)
    await click(page, '[aria-controls="reader-changes"]')
    await until(page, `!!document.querySelector('#reader-changes .file-change-card__line')`, "Recorded diff")
    await centered(page)
    expect(await page.evaluate(`document.querySelector('#reader-changes').innerText.includes('exit 0')`)).toBe(true)
    await click(page, '[aria-label="Collapse Sessions"]')
    await centered(page)
    await click(page, '[aria-label="Collapse Changes"]')
    await centered(page)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-controls')`)).toBe("reader-changes")
  } finally { await page.close() }
}, 30_000)

const checkHeader = async (page: Page) => {
  await settle(page)
  expect(await page.evaluate(`(() => {
    const bar = document.querySelector('.top-bar')
    const boxes = [...bar.querySelectorAll('button, .top-bar__brand, .remote-connection')].map(node => node.getBoundingClientRect()).filter(b => b.width > 0)
    return bar.scrollWidth <= bar.clientWidth && boxes.every((a, i) => a.left >= 0 && a.right <= innerWidth && boxes.slice(i + 1).every(b =>
      a.bottom <= b.top + .5 || a.top >= b.bottom - .5 || a.left >= b.right - .5 || a.right <= b.left + .5))
  })()`)).toBe(true)
}

for (const width of [768, 1100, 1200, 1600]) {
  test(`Reading Room keeps separated actions and reflows in both-panel mode at ${width}px`, async () => {
    const page = await open(width)
    try {
      await checkHeader(page)
      await click(page, '[aria-controls="reader-sessions"]')
      await click(page, '[aria-controls="reader-changes"]')
      await centered(page)
      expect(await page.evaluate(`document.querySelector('#reader-sessions').getBoundingClientRect().left === 0 && document.querySelector('.top-bar__repository').scrollWidth <= document.querySelector('.top-bar__repository').clientWidth + 1`)).toBe(true)
      await page.pressEscape()
      await until(page, `!document.querySelector('#reader-changes') && !!document.querySelector('#reader-sessions')`, "independent Escape")
    } finally { await page.close() }
  }, 30_000)
}

test("Timeline selection updates Inspector evidence, opens the exact Focus turn and returns to that event", async () => {
  const page = await open(1600, "timeline")
  try {
    await checkHeader(page)
    await centered(page)
    expect(await page.evaluate(`document.querySelector('[aria-controls="reader-changes"]').textContent.trim()`)).toBe("Inspector")
    await click(page, '[aria-controls="reader-changes"]')
    await click(page, '.swimlanes__card[data-kind="artifact"]')
    await until(page, `document.querySelector('#reader-changes')?.innerText.includes('exit 0') && !!document.querySelector('#reader-changes .file-change-card__line--added')`, "selected diff and checks")
    await centered(page)
    await click(page, '[data-sheet-id="event:prompt:msg_twice"]')
    await until(page, `!document.querySelector('#reader-changes .file-change-card') && !document.querySelector('#reader-changes .reader-evidence__events')`, "no evidence from another unit")
    await click(page, '.swimlanes__card[data-kind="artifact"]')
    await click(page, '.reader-evidence > button')
    await until(page, `!!document.querySelector('.conversation-pane[data-session-view="focus"] [data-message-id="msg_sorted"]') && !document.querySelector('#reader-changes')`, "Focus anchor")
    await page.pressEscape()
    await until(page, `document.activeElement?.dataset.sheetId === 'event:artifact:msg_sorted:0'`, "original Timeline event")
  } finally { await page.close() }
}, 30_000)

for (const width of [320, 390]) {
  test(`Reading Room phone ${width}px has a single Panels control, inset sheets and focus return`, async () => {
    const page = await open(width)
    try {
      await checkHeader(page)
      expect(await page.evaluate(`document.querySelector('.reader-switch__menu').getBoundingClientRect().height >= 44 && !document.querySelector('.reader-switch__options')`)).toBe(true)
      for (const panel of ["sessions", "changes"]) {
        await click(page, ".reader-switch__menu")
        await click(page, `[aria-controls="reader-${panel}"]`)
        await until(page, `!!document.querySelector('dialog[open] #reader-${panel} ${panel === "sessions" ? ".session-search" : ".file-change-card"}')`, panel)
        await settle(page)
        expect(await page.evaluate(`(() => {
          const field = document.querySelector('.reader-sheet :is(.session-search, .file-change-card)').getBoundingClientRect()
          return field.left >= 12 && field.right <= innerWidth - 12 && document.documentElement.scrollWidth <= innerWidth
        })()`)).toBe(true)
        await page.pressEscape()
        await until(page, `!document.querySelector('.reader-sheet') && document.activeElement === document.querySelector('.reader-switch__menu')`, "focus return to Panels")
      }
    } finally { await page.close() }
  }, 30_000)
}
