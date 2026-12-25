import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"

const port = 4941
const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 100; i++) { if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break; await Bun.sleep(100) }
  browser = await launchBrowser(chrome, 1440, 900)
}, 240_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const until = async (page: Page, expression: string, label: string, timeout = 60_000) => {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const settle = (page: Page) => page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))).then(() => Promise.allSettled(document.getAnimations().filter(a => a.effect.getTiming().iterations === 1).map(a => a.finished))).then(() => true)`)

const open = async (query: string, ready: string, options: { readonly reduced?: boolean } = {}) => {
  const page = await browser.openPage()
  await page.setViewport(1440, 900)
  await page.setReducedMotion(options.reduced === true)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  await until(page, `!!document.querySelector('${ready}')`, ready)
  await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
  await settle(page)
  return page
}

const newChat = `[...document.querySelectorAll('.button--primary')].find(b => b.textContent.includes('New chat'))`
const look = async (page: Page) => {
  const style = await page.evaluate(`(() => { const s = getComputedStyle(${newChat}); return { scale: s.scale, translate: s.translate, shadow: s.boxShadow } })()`, decodeRecord)
  return { scale: decodeString(style.scale), translate: decodeString(style.translate), shadow: decodeString(style.shadow) }
}
const center = async (page: Page) => {
  const [x = 0, y = 0] = await page.evaluate(`(() => { const b = ${newChat}.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2] })()`, decodeArray(decodeNumber))
  return [x, y] as const
}

test("a primary action reads differently at rest, hover, press and keyboard focus, then springs back", async () => {
  const page = await open("scenario=session-list-1440&theme=dark", ".button--primary")
  try {
    await page.mouse("mouseMoved", 4, 4)
    await settle(page)
    const rest = await look(page)
    const [x, y] = await center(page)
    await page.mouse("mouseMoved", x, y)
    await settle(page)
    const hover = await look(page)
    await page.mouse("mousePressed", x, y)
    await settle(page)
    const press = await look(page)
    await page.mouse("mouseMoved", 4, 4, true)
    await page.mouse("mouseReleased", 4, 4)
    await page.pressKey("Tab", "Tab", 9)
    await page.evaluate(`${newChat}.focus()`)
    await settle(page)
    const focus = await look(page)
    expect(rest.translate).toBe("none")
    expect(hover.translate).toBe("0px -1px")
    expect(hover.shadow).not.toBe(rest.shadow)
    expect(press.scale).toBe("0.96")
    expect(focus.shadow).not.toBe(rest.shadow)
    expect(focus.shadow).not.toBe(hover.shadow)
    expect((await look(page)).scale).not.toBe("0.97")
  } finally { await page.close() }
}, 240_000)

test("reduced motion keeps every button state distinct without travel or scale", async () => {
  const page = await open("scenario=session-list-1440&theme=light", ".button--primary", { reduced: true })
  try {
    await page.mouse("mouseMoved", 4, 4)
    const rest = await look(page)
    const [x, y] = await center(page)
    await page.mouse("mouseMoved", x, y)
    const hover = await look(page)
    await page.mouse("mousePressed", x, y)
    const press = await look(page)
    await page.mouse("mouseMoved", 4, 4, true)
    await page.mouse("mouseReleased", 4, 4)
    expect([hover.translate, press.translate].every((travel) => travel === "none" || travel === "0px")).toBe(true)
    expect(press.scale).toBe("1")
    expect(hover.shadow).not.toBe(rest.shadow)
  } finally { await page.close() }
}, 240_000)

test("recent Sessions rise in a short stagger when the library appears", async () => {
  const page = await open("view=sessions&inventoryCount=12&theme=dark", ".sessions-table__row:nth-child(4)")
  try {
    expect(await page.evaluate(`[...document.querySelectorAll('[data-stagger] > *')].slice(0, 4).map(item => getComputedStyle(item).animationDelay)`)).toEqual(["0s", "0.03s", "0.06s", "0.09s"])
  } finally { await page.close() }
}, 240_000)

for (const reduced of [false, true]) {
  test(`copying a table answers once with a pop or a shake${reduced ? " held still under reduced motion" : ""}`, async () => {
    const page = await open("scenario=reading-room-1440&sessionView=focus&details=folded&theme=dark", '[data-action="copy-table"]', { reduced })
    try {
      await page.evaluate(`document.querySelector('[data-action="copy-table"]').click()`)
      await until(page, `!!document.querySelector('[data-action="copy-table"][data-feedback]')`, "copy feedback")
      const raw = await page.evaluate(`(() => {
        const button = document.querySelector('[data-action="copy-table"]')
        return { feedback: button.dataset.feedback, label: button.getAttribute('aria-label'), animations: button.getAnimations().map(a => a.animationName), shadow: getComputedStyle(button).boxShadow }
      })()`, decodeRecord)
      const result = { feedback: decodeString(raw.feedback), label: decodeString(raw.label), animations: decodeArray(decodeString)(raw.animations), shadow: decodeString(raw.shadow) }
      expect(result.label).toBe(result.feedback === "success" ? "Copied" : "Copy failed")
      expect(result.animations).toEqual(reduced ? [] : [result.feedback === "success" ? "yc-celebrate" : "yc-shake"])
      expect(result.shadow).not.toBe("none")
    } finally { await page.close() }
  }, 240_000)
}

test("an empty Sessions filter answers in YCoding's voice", async () => {
  const page = await open("scenario=session-list-1440&theme=light", ".session-filters__option")
  try {
    await page.evaluate(`[...document.querySelectorAll('.session-filters__option')].find(option => option.textContent.trim().startsWith('Waiting')).click()`)
    await until(page, `document.querySelector('main').innerText.includes('Nothing matches that filter.')`, "warm empty filter copy")
    expect(await page.evaluate(`document.querySelector('main').innerText.includes('No matching sessions')`)).toBe(false)
  } finally { await page.close() }
}, 240_000)
