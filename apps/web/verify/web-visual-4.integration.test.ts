import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeBoolean, decodeRecord, launchBrowser, until } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  browser = await launchBrowser(chrome, 375, 812)
  for (let attempt = 0; attempt < 200; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/top-bar-review-fixture.html`).then((response) => response.ok, () => false)) return
    await Bun.sleep(100)
  }
  throw new Error("Vite did not serve the fixture")
})

afterAll(async () => {
  await browser?.close()
  server?.kill()
})

test("375px with a review waiting keeps tabs, review count and panel control apart and on screen", async () => {
  const page = await browser.openPage()
  await page.navigate(`http://127.0.0.1:${port}/verify/top-bar-review-fixture.html`)
  await until(page, "!!document.querySelector('.atelier-tabs__tab') && !!document.querySelector('.mg-row')")
  const layout = await page.evaluate(`(async () => {
    await document.fonts.ready
    const box = (element) => element.getBoundingClientRect()
    const tabs = [...document.querySelectorAll('.atelier-tabs__tab')]
    const review = box(document.querySelector('.top-bar__review'))
    const panels = box(document.querySelector('.reader-switch button'))
    return {
      tabsUnclipped: tabs.every((tab) => tab.scrollWidth <= tab.clientWidth + 1),
      tabsBeforeReview: box(tabs.at(-1)).right <= review.left,
      reviewBeforeEnd: review.right <= box(document.querySelector('.top-bar__mode')).left + 1,
      panelsOnScreen: panels.right <= innerWidth,
      named: document.querySelector('.top-bar__review').getAttribute('aria-label') === 'Open Review',
    }
  })()`, (value) => {
    const row = decodeRecord(value)
    return {
      tabsUnclipped: decodeBoolean(row.tabsUnclipped),
      tabsBeforeReview: decodeBoolean(row.tabsBeforeReview),
      reviewBeforeEnd: decodeBoolean(row.reviewBeforeEnd),
      panelsOnScreen: decodeBoolean(row.panelsOnScreen),
      named: decodeBoolean(row.named),
    }
  })
  expect(layout).toEqual({ tabsUnclipped: true, tabsBeforeReview: true, reviewBeforeEnd: true, panelsOnScreen: true, named: true })
  const sameLine = await page.evaluate(`(() => {
    const row = document.querySelector('.mg-row').getBoundingClientRect()
    const copy = document.querySelector('.mg-row__copy').getBoundingClientRect()
    const check = document.querySelector('.mg-row > svg:last-of-type').getBoundingClientRect()
    return check.left >= copy.right && check.top < copy.bottom && check.right <= row.right
  })()`, decodeBoolean)
  expect(sameLine).toBe(true)
}, 120_000)
