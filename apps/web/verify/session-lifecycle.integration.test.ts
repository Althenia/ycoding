import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser } from "./cdp"

const port = 4327
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 300; attempt += 1) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(browserPath, 1440, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Session lifecycle fixture did not start")
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

async function open(view: "chat" | "sessions") {
  if (!browser) throw new Error("Browser missing")
  const page = await browser.openPage()
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=${view}`)
  for (let attempt = 0; attempt < 600; attempt += 1) {
    if (await page.evaluate(`document.querySelector(${JSON.stringify(view === "chat" ? ".composer__input:not([disabled])" : ".sessions-table__select:not([disabled])")}) !== null`)) return page
    await Bun.sleep(50)
  }
  await page.close()
  throw new Error(`Session fixture did not render ${view}`)
}

async function goTo(page: Awaited<ReturnType<typeof open>>, destination: string, hrefPrefix = "") {
  const link = `dialog.overlay--sessions-sheet[open] .destinations a[data-destination="${destination}"]${hrefPrefix === "" ? "" : `[href^="${hrefPrefix}"]`}`
  await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
  for (let attempt = 0; attempt < 600 && !await page.evaluate(`document.querySelector(${JSON.stringify(link)}) !== null`); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`document.querySelector(${JSON.stringify(link)}).click()`)
}

describe("remote session lifecycle", () => {
  test("opens a previous session directly from Sessions without submitting a prompt", async () => {
    const page = await open("sessions")
    try {
      await page.evaluate(`document.querySelector('.sessions-table__select')?.click()`)
      expect(await page.evaluate(`location.pathname`)).toBe("/remote/session")
      expect(await page.evaluate(`new URLSearchParams(location.search).get('session_id') ?? ''`)).toBe("ses_fixture")
      expect(await page.evaluate(`new URLSearchParams(location.search).get('device_id') ?? ''`)).toBe("dev_studio")
      expect(await page.evaluate(`document.querySelector('.app--selected .composer__input') !== null`)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 30_000)

  test("keeps a Session draft when visiting Settings and returning through the resume link", async () => {
    const page = await open("chat")
    try {
      await page.evaluate(`(() => { const input = document.querySelector('.composer__input'); input.value = 'Keep this unsent prompt'; input.dispatchEvent(new Event('input', { bubbles: true })); })()`)
      await goTo(page, "settings")
      expect(await page.evaluate(`document.querySelector('.app--settings') !== null`)).toBe(true)
      await goTo(page, "chat", "/remote/session?")
      expect(await page.evaluate(`location.pathname`)).toBe("/remote/session")
      expect(await page.evaluate(`document.querySelector('.composer__input')?.value ?? ''`)).toBe("Keep this unsent prompt")
    } finally { await page.close() }
  }, 30_000)
})
