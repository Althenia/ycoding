import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, type Page } from "./cdp"

const port = 4592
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

const until = async (page: Page, expression: string, label: string) => {
  for (let attempt = 0; attempt < 2400; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const view = `document.querySelector('.conversation-pane')?.dataset.sessionView`
const composer = `document.querySelector('.composer-resident:not([inert]) .composer__input')`

const open = async () => {
  const page = await browser.openPage()
  await page.setViewport(1440, 900)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=atelier-board-1440&sessionView=board&details=folded`)
  await until(page, `document.querySelector('.conversation-pane') !== null && ${composer} !== null`, "the conversation pane and composer")
  await page.evaluate(`document.activeElement instanceof HTMLElement && document.activeElement.blur()`)
  return page
}

test("a bare slash moves focus to the composer without typing, and inside the composer it types a slash", async () => {
  const page = await open()
  try {
    expect(await page.evaluate(`document.activeElement === ${composer}`)).toBe(false)
    await page.pressKey("/", "Slash", 191, "/")
    await until(page, `document.activeElement === ${composer}`, "slash to focus the composer")
    expect(await page.evaluate(`${composer}.value`)).toBe("")
    await page.pressKey("/", "Slash", 191, "/")
    await until(page, `${composer}.value === '/'`, "a typed slash")
    expect(await page.evaluate(view)).toBe("board")
  } finally { await page.close() }
}, 240_000)

test("bare 1, 2 and 3 select a view outside the composer and type digits inside it", async () => {
  const page = await open()
  try {
    await page.pressKey("2", "Digit2", 50, "2")
    await until(page, `${view} === 'focus'`, "2 to select Focus")
    await page.pressKey("3", "Digit3", 51, "3")
    await until(page, `${view} === 'timeline'`, "3 to select Timeline")
    await page.pressKey("1", "Digit1", 49, "1")
    await until(page, `${view} === 'board'`, "1 to select Board")
    await page.evaluate(`${composer}.focus()`)
    await page.pressKey("2", "Digit2", 50, "2")
    await until(page, `${composer}.value === '2'`, "a typed digit")
    expect(await page.evaluate(view)).toBe("board")
  } finally { await page.close() }
}, 240_000)
