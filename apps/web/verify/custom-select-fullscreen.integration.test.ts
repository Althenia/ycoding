import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeBoolean, decodeNumber, decodeRecord, type Page } from "./cdp"

const port = 4207
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60 && !(await ready()); attempt += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start the custom selector fixture server")
  browser = await launchBrowser(browserPath, 390, 844)
})

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

describe("shared selector mobile sheets", () => {
  test("places sparse workspace and color scheme sheets directly below the grab handle", async () => {
    for (const [scenario, selector, title, count] of [
      ["session-list-390", '.sessions-page [aria-label="Workspace"]', "Select workspace", 4],
      ["autonomy-goal-notification-settings-390", '[aria-label="Color scheme"]', "Select Color Scheme", 4],
    ] as const) {
      const page = await requireBrowser().openPage()
      try {
        await page.setMobileViewport(390, 844)
        await page.navigate(`${url()}/verify/remote.html?scenario=${scenario}`)
        if (title === "Select Color Scheme") await openNamedTheme(page)
        await waitFor(page, `document.querySelector(${JSON.stringify(selector)}) !== null`)
        await page.evaluate(`document.querySelector(${JSON.stringify(selector)}).click()`)
        await waitFor(page, `document.querySelector('.custom-select__dialog[open]') !== null`)
        await page.evaluate(`Promise.all(document.querySelector('.custom-select__dialog .overlay__surface').getAnimations().map(animation => animation.finished))`)
        expect(await page.evaluate(`document.querySelector('.custom-select__dialog .overlay__title').textContent`)).toBe(title)
        expect(await page.evaluate(`document.querySelectorAll('.custom-select__dialog [role="option"]').length`)).toBe(count)
        const state = await geometry(page)
        expect(state.headingHeight, JSON.stringify({ title, state })).toBeLessThanOrEqual(64)
        expect(state.handleHeadGap).toBeCloseTo(state.handleBottomMargin, 0)
        expect(state.bodyHeadGap).toBeCloseTo(0, 0)
        expect(state.subtitleBodyGap).toBeCloseTo(state.bodyPaddingTop, 0)
        expect(state.listSubtitleGap).toBeCloseTo(state.subtitleListMargin, 0)
        expect(state.fullHeight).toBe(false)
        expect(state.contentSized).toBe(true)
        expect(state.bottomTracksVisualViewport).toBe(true)
        expect(state.tallestOption).toBeGreaterThanOrEqual(44)
        expect(state.tallestOption).toBeLessThanOrEqual(56)
        expect(state.confirmReachable).toBe(true)
        expect(state.bodyClipped).toBe(true)
        expect(state.pageOverflow).toBe(false)
      } finally {
        await page.close()
      }
    }
  }, 30_000)

  test("fills the visual viewport and keeps only the option list scrollable below 768px", async () => {
    for (const width of [390, 767] as const) {
      const page = await openSchemePicker(width, 844)
      try {
        await page.evaluate(`(() => {
          const list = document.querySelector('.custom-select__list')
          const option = list?.querySelector('[role="option"]')
          if (!list || !option) throw new Error('Color scheme options are missing')
          list.append(...Array.from({ length: 24 }, () => option.cloneNode(true)))
        })()`)
        const initial = await geometry(page)
        expect(initial.fullHeight, JSON.stringify({ width, initial })).toBe(true)
        expect(initial.topTracksVisualViewport, JSON.stringify({ width, initial })).toBe(true)
        expect(initial.headingReachable).toBe(true)
        expect(initial.headingHeight).toBeLessThanOrEqual(64)
        expect(initial.handleHeadGap).toBeLessThanOrEqual(initial.handleBottomMargin + 1)
        expect(initial.handleHeadGap).toBeGreaterThanOrEqual(initial.handleBottomMargin - 1)
        expect(initial.listSubtitleGap).toBeLessThanOrEqual(initial.subtitleListMargin + 1)
        expect(initial.listSubtitleGap).toBeGreaterThanOrEqual(initial.subtitleListMargin - 1)
        expect(initial.confirmReachable).toBe(true)
        expect(initial.listScrollable).toBe(true)
        expect(initial.bodyClipped).toBe(true)
        expect(initial.pageOverflow).toBe(false)

        await page.evaluate(`(() => { const list = document.querySelector('.custom-select__list'); list.scrollTop = list.scrollHeight })()`)
        const scrolled = await geometry(page)
        expect(scrolled.confirmTop).toBe(initial.confirmTop)
        expect(scrolled.headingTop).toBe(initial.headingTop)

        await page.setMobileViewport(width, 620)
        await waitFor(page, `Math.abs(document.querySelector('.custom-select__dialog .overlay__surface').getBoundingClientRect().height - window.visualViewport.height) <= 1`)
        const resized = await geometry(page)
        expect(resized.fullHeight, JSON.stringify({ width, resized })).toBe(true)
        expect(resized.topTracksVisualViewport, JSON.stringify({ width, resized })).toBe(true)
        expect(resized.confirmReachable).toBe(true)
        expect(resized.pageOverflow).toBe(false)

        const before = await page.evaluate(`document.querySelector('[aria-label="Color scheme"] .custom-select__value')?.textContent?.trim() ?? ''`)
        await page.evaluate(`document.querySelector('.custom-select__option[aria-selected="false"]')?.click()`)
        expect(await page.evaluate(`document.querySelector('[aria-label="Color scheme"] .custom-select__value')?.textContent?.trim() ?? ''`)).toBe(before)
        await page.pressEscape()
        expect(await page.evaluate(`document.querySelector('.custom-select__dialog')?.open === false && document.activeElement?.getAttribute('aria-label') === 'Color scheme'`)).toBe(true)
        expect(await page.evaluate(`document.querySelector('[aria-label="Color scheme"] .custom-select__value')?.textContent?.trim() ?? ''`)).toBe(before)
      } finally {
        await page.close()
      }
    }
  }, 40_000)

  test("retains the anchored popover at 768px", async () => {
    const page = await openSchemePicker(768, 900)
    try {
      const state = await page.evaluate(`(() => {
        const surface = document.querySelector('.custom-select__surface')
        const trigger = document.querySelector('[aria-label="Color scheme"]')
        const box = surface?.getBoundingClientRect()
        const anchor = trigger?.getBoundingClientRect()
        return {
          dialog: document.querySelector('.custom-select__dialog') !== null,
          bounded: !!box && box.left >= 0 && box.right <= innerWidth && box.top >= 0 && box.bottom <= innerHeight,
          anchored: !!box && !!anchor && (box.top >= anchor.bottom || box.bottom <= anchor.top),
          width: box?.width ?? 0,
          height: box?.height ?? 0,
        }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, dialog: (decodeBoolean)(record["dialog"]), bounded: (decodeBoolean)(record["bounded"]), anchored: (decodeBoolean)(record["anchored"]), width: (decodeNumber)(record["width"]), height: (decodeNumber)(record["height"]) } })
      expect(state.dialog).toBe(false)
      expect(state.bounded).toBe(true)
      expect(state.anchored).toBe(true)
      expect(state.width).toBeLessThan(768)
      expect(state.height).toBeLessThan(900)
    } finally {
      await page.close()
    }
  }, 20_000)
})

async function openNamedTheme(page: Pick<Page, "evaluate">) {
  await waitFor(page, `document.querySelector('[aria-labelledby="appearance-settings"] .preferences__more') !== null`)
  await page.evaluate(`document.querySelector('[aria-labelledby="appearance-settings"] .preferences__more').open = true`)
}

async function openSchemePicker(width: number, height: number) {
  const page = await requireBrowser().openPage()
  if (width < 768) await page.setMobileViewport(width, height)
  else await page.setViewport(width, height)
  await page.navigate(`${url()}/verify/remote.html?scenario=conversation-workspace-390`)
  await waitFor(page, `document.querySelector(".top-bar__switcher") !== null`)
  await page.evaluate(`document.querySelector(".top-bar__switcher").click()`)
  await waitFor(page, `document.querySelector('a[href="/remote/settings"]') !== null`)
  await page.evaluate(`document.querySelector('a[href="/remote/settings"]')?.click()`)
  await openNamedTheme(page)
  await waitFor(page, `document.querySelector('[aria-label="Color scheme"]') !== null`)
  await page.evaluate(`document.querySelector('[aria-label="Color scheme"]')?.click()`)
  await waitFor(page, width < 768 ? `document.querySelector('.custom-select__dialog[open]') !== null` : `document.querySelector('.custom-select__surface [role="listbox"]') !== null`)
  await page.evaluate(`Promise.all([...document.querySelector('.custom-select__dialog .overlay__surface, .custom-select__surface')?.getAnimations() ?? []].map(animation => animation.finished))`)
  return page
}

async function geometry(page: Pick<Page, "evaluate">) {
  return page.evaluate(`(() => {
    const viewport = window.visualViewport
    const dialog = document.querySelector('.custom-select__dialog')
    const surface = dialog?.querySelector('.overlay__surface')
    const body = dialog?.querySelector('.overlay__body')
    const list = dialog?.querySelector('.custom-select__list')
    const heading = dialog?.querySelector('.overlay__head')
    const confirm = dialog?.querySelector('.custom-select__confirm')
    const subtitle = dialog?.querySelector('.custom-select__subtitle')
    if (!(surface instanceof HTMLElement) || !(body instanceof HTMLElement) || !(list instanceof HTMLElement) || !(heading instanceof HTMLElement) || !(confirm instanceof HTMLElement) || !(subtitle instanceof HTMLElement) || !viewport) throw new Error('Mobile selector sheet is incomplete')
    const surfaceBox = surface.getBoundingClientRect()
    const headingBox = heading.getBoundingClientRect()
    const confirmBox = confirm.getBoundingClientRect()
    const subtitleBox = subtitle.getBoundingClientRect()
    const listBox = list.getBoundingClientRect()
    const handleStyle = getComputedStyle(surface, '::before')
    const viewportTop = viewport.offsetTop
    const viewportBottom = viewportTop + viewport.height
    return {
      fullHeight: Math.abs(surfaceBox.height - viewport.height) <= 1,
      contentSized: surfaceBox.height < viewport.height - 8,
      bottomTracksVisualViewport: Math.abs(surfaceBox.bottom - viewportBottom) <= 2,
      tallestOption: Math.max(0, ...[...dialog.querySelectorAll('[role="option"]')].map((option) => option.getBoundingClientRect().height)),
      topTracksVisualViewport: Math.abs(surfaceBox.top - viewportTop) <= 1,
      headingReachable: headingBox.top >= viewportTop && headingBox.bottom <= viewportBottom,
      confirmReachable: confirmBox.top >= viewportTop && confirmBox.bottom <= viewportBottom,
      listScrollable: getComputedStyle(list).overflowY === 'auto' && list.scrollHeight > list.clientHeight,
      bodyClipped: getComputedStyle(body).overflow === 'hidden' && body.scrollHeight === body.clientHeight,
      pageOverflow: document.documentElement.scrollWidth > innerWidth,
      headingTop: headingBox.top,
      headingHeight: headingBox.height,
      handleHeadGap: headingBox.top - surfaceBox.top - parseFloat(getComputedStyle(surface).paddingTop) - parseFloat(handleStyle.blockSize),
      handleBottomMargin: parseFloat(handleStyle.marginBottom),
      bodyHeadGap: body.getBoundingClientRect().top - headingBox.bottom,
      subtitleBodyGap: subtitleBox.top - body.getBoundingClientRect().top,
      bodyPaddingTop: parseFloat(getComputedStyle(body).paddingTop),
      listSubtitleGap: listBox.top - subtitleBox.bottom,
      subtitleListMargin: parseFloat(getComputedStyle(list).marginBlockStart),
      confirmTop: confirmBox.top,
      surfaceTop: surfaceBox.top,
      surfaceBottom: surfaceBox.bottom,
      viewportTop,
      viewportHeight: viewport.height,
      confirmBottom: confirmBox.bottom,
    }
  })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, fullHeight: (decodeBoolean)(record["fullHeight"]), contentSized: (decodeBoolean)(record["contentSized"]), bottomTracksVisualViewport: (decodeBoolean)(record["bottomTracksVisualViewport"]), tallestOption: (decodeNumber)(record["tallestOption"]), topTracksVisualViewport: (decodeBoolean)(record["topTracksVisualViewport"]), headingReachable: (decodeBoolean)(record["headingReachable"]), confirmReachable: (decodeBoolean)(record["confirmReachable"]), listScrollable: (decodeBoolean)(record["listScrollable"]), bodyClipped: (decodeBoolean)(record["bodyClipped"]), pageOverflow: (decodeBoolean)(record["pageOverflow"]), headingTop: (decodeNumber)(record["headingTop"]), headingHeight: (decodeNumber)(record["headingHeight"]), handleHeadGap: (decodeNumber)(record["handleHeadGap"]), handleBottomMargin: (decodeNumber)(record["handleBottomMargin"]), bodyHeadGap: (decodeNumber)(record["bodyHeadGap"]), subtitleBodyGap: (decodeNumber)(record["subtitleBodyGap"]), bodyPaddingTop: (decodeNumber)(record["bodyPaddingTop"]), listSubtitleGap: (decodeNumber)(record["listSubtitleGap"]), subtitleListMargin: (decodeNumber)(record["subtitleListMargin"]), confirmTop: (decodeNumber)(record["confirmTop"]), surfaceTop: (decodeNumber)(record["surfaceTop"]), surfaceBottom: (decodeNumber)(record["surfaceBottom"]), viewportTop: (decodeNumber)(record["viewportTop"]), viewportHeight: (decodeNumber)(record["viewportHeight"]), confirmBottom: (decodeNumber)(record["confirmBottom"]) } })
}

async function waitFor(page: Pick<Page, "evaluate">, expression: string) {
  for (let attempt = 0; attempt < 400; attempt += 1) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(50)
  }
  throw new Error(`Browser condition did not settle: ${expression}`)
}

async function ready(): Promise<boolean> {
  return fetch(`${url()}/verify/remote.html`).then((response) => response.ok, () => false)
}

function url(): string {
  return `http://127.0.0.1:${port}`
}

function requireBrowser() {
  if (!browser) throw new Error("Browser setup did not complete")
  return browser
}
