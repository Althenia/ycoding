import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4211
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 300 && !(await ready()); attempt += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start the remote fixture server")
  browser = await launchBrowser(browserPath, 768, 900)
})

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

describe("tablet remote navigation", () => {
  const destinations = ["chat", "sessions", "projects", "workspaces", "usage", "settings"]
  const openSheet = async (page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>) => {
    await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
    for (let attempt = 0; attempt < 750 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet') !== null && !document.querySelector('.overlay--sessions-sheet').getAnimations({ subtree: true }).some(animation => animation.playState === 'running')`); attempt += 1) await Bun.sleep(40)
  }
  const settled = async (page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>, text: string) => {
    for (let attempt = 0; attempt < 300 && !await page.evaluate(`document.body.innerText.includes(${JSON.stringify(text)})`); attempt += 1) await Bun.sleep(100)
  }

  test("keeps one top bar and its six destinations reachable from tablet width through desktop, and closes the sheet back to its trigger", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(768, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-768`)
      await settled(page, "Token expiry refactor")
      for (const width of [768, 1023, 1024, 1279, 1280, 1440] as const) {
        await page.setViewport(width, 900)
        expect(await page.evaluate(`document.querySelectorAll('.workspace__rail, .activity-bar, .bottom-nav, .app-header__menu').length`)).toBe(0)
        expect(await page.evaluate(`(() => { const bar = document.querySelector('.top-bar').getBoundingClientRect(), trigger = document.querySelector('.top-bar__switcher').getBoundingClientRect(); return bar.top >= 0 && bar.right <= innerWidth && trigger.width > 0 && trigger.height >= 32 && document.documentElement.scrollWidth <= innerWidth })()`)).toBe(true)
        expect(await page.evaluate(`document.querySelector('.top-bar__title').textContent.trim()`)).toBe("Token expiry refactor")
        await openSheet(page)
        expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations a')].map(link => link.dataset.destination)`, decodeArray(decodeString))).toEqual(destinations)
        expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations a')].every(link => { const box = link.getBoundingClientRect(); return box.width >= 44 && box.height >= parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--yc-control-h-dense')) })`)).toBe(true)
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
        await page.pressEscape()
        for (let attempt = 0; attempt < 750 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet') === null`); attempt += 1) await Bun.sleep(40)
        expect(await page.evaluate(`document.activeElement === document.querySelector('.top-bar__switcher')`)).toBe(true)
      }
    } finally { await page.close() }
  }, 60_000)

  test("labels the compact destinations clearly without clipping at phone widths", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setCoarsePointer(true)
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-390`)
      await settled(page, "Token expiry refactor")
      for (const width of [320, 390] as const) {
        await page.setViewport(width, 844)
        await openSheet(page)
        const state = await page.evaluate(`(() => {
          const items = [...document.querySelectorAll('.overlay--sessions-sheet .destinations a')];
          const label = item => item.querySelector('.destinations__label');
          return {
            keys: items.map(item => item.dataset.destination),
            labels: items.map(item => label(item).textContent.trim()),
            widths: items.map(item => item.getBoundingClientRect().width),
            heights: items.map(item => item.getBoundingClientRect().height),
            clipped: items.some(item => label(item).scrollWidth > label(item).clientWidth + 1 || item.scrollWidth > item.clientWidth + 1),
            inside: items.every(item => { const box = item.getBoundingClientRect(); return box.left >= 0 && box.right <= innerWidth }),
            overflow: document.documentElement.scrollWidth > innerWidth,
          };
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, keys: (decodeArray(decodeString))(record["keys"]), labels: (decodeArray(decodeString))(record["labels"]), widths: (decodeArray(decodeNumber))(record["widths"]), heights: (decodeArray(decodeNumber))(record["heights"]), clipped: (decodeBoolean)(record["clipped"]), inside: (decodeBoolean)(record["inside"]), overflow: (decodeBoolean)(record["overflow"]) } })
        expect(state.keys).toEqual(destinations)
        expect(state.labels).toEqual(["Chat", "Sessions", "Projects", "Workspaces", "Usage", "Settings"])
        expect(state.widths.every((value) => value >= 44)).toBe(true)
        expect(state.heights.every((value) => value >= 44)).toBe(true)
        expect(state.clipped).toBe(false)
        expect(state.inside).toBe(true)
        expect(state.overflow).toBe(false)
        await page.pressEscape()
        for (let attempt = 0; attempt < 750 && !await page.evaluate(`document.querySelector('.overlay--sessions-sheet') === null`); attempt += 1) await Bun.sleep(40)
      }
    } finally { await page.close() }
  }, 30_000)

  test("shows the top bar and its destinations without a header toggle or rail on routes that show no conversation", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(768, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=autonomy-goal-notification-settings-768`)
      await settled(page, "Appearance")
      expect(await page.evaluate(`document.querySelectorAll('.workspace__rail, .activity-bar, .bottom-nav, .app-header__menu').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('.top-bar__switcher').getBoundingClientRect().width > 0`)).toBe(true)
      await openSheet(page)
      expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations a')].filter(link => link.getBoundingClientRect().width > 0).map(link => link.dataset.destination)`, decodeArray(decodeString))).toEqual(destinations)
      expect(await page.evaluate(`document.querySelector('.overlay--sessions-sheet .destinations [aria-current="page"]')?.dataset.destination`)).toBe("settings")
    } finally { await page.close() }
  }, 30_000)
})

function requireBrowser() {
  if (!browser) throw new Error("Browser was not initialized")
  return browser
}

async function ready(): Promise<boolean> {
  try {
    return (await fetch(`http://127.0.0.1:${port}/verify/remote.html`)).ok
  } catch {
    return false
  }
}
