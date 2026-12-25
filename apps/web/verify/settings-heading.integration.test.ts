import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeNumber, decodeRecord, decodeString, launchBrowser } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME!
let port = 0
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 300 && !(await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((r) => r.ok, () => false)); i++) await Bun.sleep(100)
  browser = await launchBrowser(chrome, 1363, 936)
}, 90_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

async function measure(hash: string, title: string, width: number) {
  const page = await browser!.openPage()
  try {
    await page.setViewport(width, 936)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=settings${hash}`)
    const ready = `[...document.querySelectorAll('.preferences__heading h1')].some(node => node.textContent.trim() === ${JSON.stringify(title)} && node.getClientRects().length)`
    for (let i = 0; i < 400 && (await page.evaluate(ready)) !== true; i++) await Bun.sleep(100)
    expect(await page.evaluate(ready)).toBe(true)
    await page.evaluate(`document.fonts.ready`)
    return await page.evaluate(`(() => {
      const heading = document.querySelector('.preferences__heading'), h1 = heading.querySelector('h1').getBoundingClientRect()
      const above = heading.querySelector('h1').previousElementSibling, eyebrow = above?.getBoundingClientRect(), reset = heading.querySelector('.preferences__reset')?.getBoundingClientRect()
      const box = heading.getBoundingClientRect()
      return { eyebrow: above?.textContent.trim() ?? '', titleInset: h1.left - box.left, eyebrowInset: eyebrow ? eyebrow.left - box.left : -1, eyebrowGap: eyebrow ? h1.top - eyebrow.bottom : -1, resetTrailing: reset ? box.right - reset.right : -100, resetAfterTitle: reset ? reset.left - h1.right : -1 }
    })()`, (value: unknown) => {
      const record = decodeRecord(value)
      return { eyebrow: decodeString(record["eyebrow"]), titleInset: decodeNumber(record["titleInset"]), eyebrowInset: decodeNumber(record["eyebrowInset"]), eyebrowGap: decodeNumber(record["eyebrowGap"]), resetTrailing: decodeNumber(record["resetTrailing"]), resetAfterTitle: decodeNumber(record["resetAfterTitle"]) }
    })
  } finally { await page.close() }
}

describe("settings page heading", () => {
  for (const width of [1363, 950, 375]) {
    for (const [hash, title, eyebrow] of [["#screen/67", "Pair a device", "Access & navigation"], ["#screen/101", "System overview", "Management"]] as const) {
      test(`${title} at ${width}px puts the eyebrow above the title on one left edge`, async () => {
        const box = await measure(hash, title, width)
        expect(box.eyebrow).toBe(eyebrow)
        expect(Math.abs(box.titleInset)).toBeLessThanOrEqual(1)
        expect(Math.abs(box.eyebrowInset)).toBeLessThanOrEqual(1)
        expect(box.eyebrowGap).toBeGreaterThanOrEqual(8)
      }, 60_000)
    }
    test(`Appearance at ${width}px keeps the title left and Reset at the right`, async () => {
      const box = await measure("#settings/appearance", "Appearance", width)
      expect(Math.abs(box.titleInset)).toBeLessThanOrEqual(1)
      expect(Math.abs(box.resetTrailing)).toBeLessThanOrEqual(7)
      expect(box.resetAfterTitle).toBeGreaterThan(0)
    }, 60_000)
  }
})
