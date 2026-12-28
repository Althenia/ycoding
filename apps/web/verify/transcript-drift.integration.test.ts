import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeNumber, decodeRecord, launchBrowser } from "./cdp"

const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("YCODING_WEB_CHROME is required")
const port = 49_700 + (process.pid % 200)
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let attempt = 0; attempt < 200; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/transcript-drift.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 900, 800)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("The transcript drift fixture did not start")
}, 30_000)

afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited }, 30_000)

const readingRow = `(() => {
  const scroller = document.querySelector('.workspace__scroll'), edge = scroller.getBoundingClientRect().top
  const walker = document.createTreeWalker(scroller, NodeFilter.SHOW_TEXT)
  while (walker.nextNode()) {
    const name = walker.currentNode.textContent.match(/MSG-116 /)
    if (name && !walker.currentNode.parentElement.closest('nav, [class*=rail], [inert]')) return { top: walker.currentNode.parentElement.getBoundingClientRect().top - edge }
  }
  return { top: -100000 }
})()`

const top = (value: unknown) => decodeNumber(decodeRecord(value)["top"])

for (const [where, from, count] of [["far above", 20, 20], ["just above", 100, 12]] as const) {
  test(`older recall rows arriving ${where} a reader scrolled slightly up leave the row being read in place`, async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript-drift.html`)
      for (let attempt = 0; attempt < 200 && !(await page.evaluate(`!!document.querySelector('.workspace__scroll')?.textContent.includes('MSG-119')`, (value) => value === true)); attempt++) await Bun.sleep(100)
      await Bun.sleep(1_000)
      await page.wheel(450, 400, 0, -40)
      await Bun.sleep(800)
      const before = await page.evaluate(readingRow, top)
      expect(before).toBeGreaterThanOrEqual(0)
      await page.evaluate(`(() => {
        const root=document.querySelector('.workspace__scroll'); window.positions=[]
        const sample=()=> { window.positions.push((${readingRow}).top); window.driftFrame=requestAnimationFrame(sample) }
        sample(); window.insert(${from}, ${count})
      })()` )
      await Bun.sleep(1_500)
      expect(await page.evaluate(`(() => { cancelAnimationFrame(window.driftFrame); return window.positions.length>1 && window.positions.every(top=>Math.abs(top-${before})<=1) })()`)).toBe(true)
      expect(Math.abs((await page.evaluate(readingRow, top)) - before)).toBeLessThanOrEqual(1)
    } finally { await page.close() }
  }, 60_000)
}
