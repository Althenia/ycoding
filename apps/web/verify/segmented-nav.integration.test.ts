import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeRecord, launchBrowser } from "./cdp"

const port = 4541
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

for (const theme of ["light", "dark"]) for (const width of [320, 400, 479, 480, 590, 767, 768, 840, 841, 1099, 1100, 1440]) {
  test(`at ${width}px in ${theme} the segmented view tabs stay whole, readable, inside the bar and under their raised mark`, async () => {
    const page = await browser.openPage()
    await page.setViewport(width, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=atelier-showcase-1440&sessionView=focus&details=folded`)
    try {
      for (let attempt = 0; attempt < 480; attempt++) { if (await page.evaluate(`document.querySelector('.atelier-tabs__indicator--ready') !== null`) === true) break; await Bun.sleep(25) }
      await page.evaluate(`document.documentElement.dataset.theme = '${theme}'`)
      await Bun.sleep(450)
      const shot = process.env.SEGMENTED_NAV_SHOTS
      if (shot) await Bun.write(`${shot}/${theme}-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
      const measured = await page.evaluate(`(() => {
        const tabs = document.querySelector('.atelier-tabs'), well = tabs.getBoundingClientRect(), bar = document.querySelector('.top-bar').getBoundingClientRect()
        const segments = [...tabs.querySelectorAll('.atelier-tabs__tab')], boxes = segments.map((tab) => tab.getBoundingClientRect())
        const mark = tabs.querySelector('.atelier-tabs__indicator').getBoundingClientRect(), selected = tabs.querySelector('[aria-selected="true"]').getBoundingClientRect()
        const scroller = tabs.parentElement, middle = getComputedStyle(scroller)
        const visible = (box) => box.left >= scroller.getBoundingClientRect().left - 0.5 && box.right <= scroller.getBoundingClientRect().right + 0.5
        const style = getComputedStyle(segments[0]), mark_style = getComputedStyle(tabs.querySelector('.atelier-tabs__indicator'))
        return {
          count: segments.length,
          insideBar: well.left >= bar.left - 0.5 && well.right <= bar.right + 0.5,
          allVisible: boxes.every(visible),
          apart: boxes.every((box, i) => i === 0 || box.left >= boxes[i - 1].right + 1.5),
          heights: boxes.map((box) => Math.round(box.height)),
          widest: Math.max(...boxes.map((box) => box.width)),
          widths: boxes.map((box) => Math.round(box.width)),
          labelsFit: segments.every((tab) => tab.scrollWidth <= tab.clientWidth + 1),
          iconsShown: segments.every((tab) => ${width} > 590 ? tab.querySelector('svg').getBoundingClientRect().width === 16 : getComputedStyle(tab.querySelector('svg')).display === 'none'),
          markUnderSelected: Math.abs(mark.left - selected.left) <= 1.5 && Math.abs(mark.width - selected.width) <= 1.5 && mark.top >= well.top && mark.bottom <= well.bottom,
          markRadius: mark_style.borderTopLeftRadius, wellRadius: getComputedStyle(tabs).borderTopLeftRadius, upper: style.textTransform,
          overflowsRow: scroller.scrollWidth > scroller.clientWidth + 1, rowOverflowX: middle.overflowX,
        }
      })()`, decodeRecord)
      expect(measured.count).toBe(3)
      expect(measured.insideBar).toBe(true)
      expect(measured.apart).toBe(true)
      expect(measured.labelsFit).toBe(true)
      expect(measured.markUnderSelected).toBe(true)
      expect(measured.markRadius).toBe("9px")
      expect(measured.wellRadius).toBe("13px")
      expect(measured.upper).toBe("none")
      expect(measured.heights).toEqual(width > 590 ? [32, 32, 32] : [30, 30, 30])
      expect(measured.iconsShown).toBe(true)
      if (width >= 841) expect(measured.widths).toEqual([107, 107, 107])
      expect(measured.allVisible, JSON.stringify(measured)).toBe(true)
    } finally { await page.close() }
  }, 60_000)
}
