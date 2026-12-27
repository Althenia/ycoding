import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"
import { freePort } from "./free-port"

let port = 0
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 60; i++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/transcript.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 390, 844)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Compaction checkpoint fixture did not start")
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

describe("history from before a compaction", () => {
  test("stays readable and keeps loading older messages at phone and desktop sizes in both themes", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) {
        await page.setViewport(width!, height!)
        await page.setReducedMotion(true)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?checkpoint&theme=${theme}`)
        for (let attempt = 0; attempt < 100 && !await page.evaluate(`document.querySelector('[data-message-id="msg_after_19"]') !== null`); attempt++) await Bun.sleep(50)
        await page.evaluate(`(async () => {
          const scroll = document.querySelector('.workspace__scroll')
          await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))
          if (!scroll || scroll.scrollTop <= 0) throw new Error('The transcript did not open at the latest messages')
          scroll.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -1000 }))
          scroll.scrollTop = 0
          scroll.dispatchEvent(new Event('scroll'))
          for (let waited = 0; window.olderRequests === 0 && waited < 5000; waited += 50) await new Promise((resolve) => setTimeout(resolve, 50))
          await new Promise((resolve) => setTimeout(resolve, 300))
        })()`)
        const result = await page.evaluate(`(() => {
          const scroll = document.querySelector('.workspace__scroll')
          return { ids: [...document.querySelectorAll('.transcript [data-message-id]')].map((row) => row.getAttribute('data-message-id')).slice(0, 3).join(' '),
            text: document.querySelector('.transcript')?.textContent ?? '', olderRequests: window.olderRequests,
            scrollTop: scroll.scrollTop, overflow: document.documentElement.scrollWidth > innerWidth }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ids: decodeString(record["ids"]), text: decodeString(record["text"]), olderRequests: decodeNumber(record["olderRequests"]), scrollTop: decodeNumber(record["scrollTop"]), overflow: decodeBoolean(record["overflow"]) } })
        expect(result.ids).toBe("msg_covered_old msg_covered_new msg_after_0")
        expect(result.text).not.toMatch(/compact|compress|tokens/i)
        expect(result.olderRequests).toBe(1)
        expect(result.scrollTop).toBe(0)
        expect(result.overflow).toBe(false)
      }
    } finally { await page.close() }
  }, 240_000)
})
