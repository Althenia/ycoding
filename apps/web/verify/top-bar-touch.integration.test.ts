import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeArray, decodeNumber, decodeString, launchBrowser } from "./cdp"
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
  browser = await launchBrowser(chrome, 390, 844)
}, 90_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

describe("Session top row on a touch phone", () => {
  for (const width of [320, 360, 390]) {
    test(`at ${width}px every control is a 44px target with readable, unclipped, unoverlapped content`, async () => {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, 844)
        await page.setCoarsePointer(true)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?theme=dark&view=chat&paletteAcceptance=1`)
        const ready = `!!document.querySelector('.app .top-bar:not([inert]) .atelier-tabs__tab')?.getClientRects().length`
        for (let i = 0; i < 400 && (await page.evaluate(ready)) !== true; i++) await Bun.sleep(100)
        expect(await page.evaluate(ready)).toBe(true)
        await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
        await page.evaluate(`document.fonts.ready`)
        await Bun.sleep(500)
        const faults = await page.evaluate(`(() => {
          const bar = document.querySelector('.app .top-bar:not([inert])')
          const name = node => node.getAttribute('aria-label') || node.textContent.trim()
          const controls = [...bar.querySelectorAll('button, a[href]')].filter(node => node.getClientRects().length).map(node => ({ node, name: name(node), box: node.getBoundingClientRect() }))
          const faults = []
          for (const item of controls) {
            if (item.box.width < 43.5 || item.box.height < 43.5) faults.push('small ' + item.name + ' ' + item.box.width + 'x' + item.box.height)
            if (item.box.left < -0.5 || item.box.right > innerWidth + 0.5) faults.push('outside ' + item.name)
          }
          controls.forEach((a, i) => controls.slice(i + 1).forEach(b => {
            const x = Math.min(a.box.right, b.box.right) - Math.max(a.box.left, b.box.left), y = Math.min(a.box.bottom, b.box.bottom) - Math.max(a.box.top, b.box.top)
            if (x > 1 && y > 1 && !a.node.contains(b.node) && !b.node.contains(a.node)) faults.push('overlap ' + a.name + ' / ' + b.name)
          }))
          for (const tab of bar.querySelectorAll('.atelier-tabs__tab')) if (tab.scrollWidth > tab.clientWidth + 1) faults.push('clipped ' + name(tab))
          for (const node of bar.querySelectorAll('*')) {
            const own = [...node.childNodes].some(child => child.nodeType === 3 && child.textContent.trim())
            const box = node.getBoundingClientRect()
            if (own && box.width > 2 && box.height > 2 && parseFloat(getComputedStyle(node).fontSize) < 12) faults.push('below type floor ' + node.textContent.trim())
          }
          return faults
        })()`, decodeArray(decodeString))
        expect(faults).toEqual([])
        expect(await page.evaluate(`document.documentElement.scrollWidth - innerWidth`, decodeNumber)).toBeLessThanOrEqual(1)
      } finally { await page.close() }
    }, 60_000)
  }
})
