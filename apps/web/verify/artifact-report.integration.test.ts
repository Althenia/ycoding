import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser } from "./cdp"
import { freePort } from "./free-port"

const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let port = 0
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 100 && !await fetch(`http://127.0.0.1:${port}/verify/artifact-report-fixture.html`).then((response) => response.ok, () => false); i++) await Bun.sleep(100)
  browser = await launchBrowser(executable, 1280, 900)
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const visibleRows = `['renewal quote totals match', 'renewal declines an expired card'].filter(title => [...document.querySelectorAll('body *')].some(node => node.childElementCount === 0 && node.textContent.trim() === title && node.getClientRects().length > 0))`

test("a generated Playwright HTML report renders its test rows inside the opaque report frame", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-report-fixture.html`)
    const reports = async () => (await page.evaluateInFrames(`({ origin: self.origin, rows: ${visibleRows} })`)).filter((frame) => frame.url === "about:srcdoc").map((frame) => frame.value)
    for (let i = 0; i < 100 && !JSON.stringify(await reports()).includes("expired card"); i++) await Bun.sleep(100)
    expect(await reports()).toEqual([{ origin: "null", rows: ["renewal quote totals match", "renewal declines an expired card"] }])
    expect(await page.evaluate(`document.querySelector('iframe').getAttribute('sandbox')`)).toBe("allow-scripts")
    expect(await page.evaluate(`document.body.dataset.reportFailure ?? null`)).toBe(null)
  } finally { await page.close() }
}, 30_000)
