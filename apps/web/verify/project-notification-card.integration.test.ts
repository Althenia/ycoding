import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4767
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: process.env.YCODING_CARD_CAPTURE_DIR ? Bun.file(`${process.env.YCODING_CARD_CAPTURE_DIR}/vite.log`) : "ignore",
    stderr: process.env.YCODING_CARD_CAPTURE_DIR ? Bun.file(`${process.env.YCODING_CARD_CAPTURE_DIR}/vite-error.log`) : "ignore",
  })
  for (let attempt = 0; attempt < 100; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((result) => result.ok, () => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(executable, 1440, 900)
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

async function wait(page: Page, expression: string) {
  for (let attempt = 0; attempt < 150; attempt++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(40)
  }
  throw new Error(`Project cards did not settle: ${expression}`)
}

async function openCards(page: Page, theme: "light" | "dark") {
  await page.setColorScheme(theme)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=coordination-projects-1440&projectCards=1&theme=${theme}`)
  await wait(page, `!!document.querySelector('.project-card')`)
  await page.evaluate(`document.querySelectorAll('.fixture__banner,.fixture__controls').forEach(element => element.remove())`)
  expect(await page.evaluate(`document.documentElement.dataset.theme`)).toBe(theme)
  if (!await page.evaluate(`[...document.querySelectorAll('button')].some(e => e.getAttribute('aria-label') === 'Open Master conversation for Release train' && e.getClientRects().length > 0)`)) {
    await page.evaluate(`[...document.querySelectorAll('button')].find(e => e.getAttribute('aria-label') === 'View project Release train').click()`)
    await wait(page, `[...document.querySelectorAll('button')].some(e => e.getAttribute('aria-label') === 'Open Master conversation for Release train' && e.getClientRects().length > 0)`)
  }
  await page.evaluate(`[...document.querySelectorAll('button')].find(e => e.getAttribute('aria-label') === 'Open Master conversation for Release train' && e.getClientRects().length > 0).click()`)
  await wait(page, `document.querySelectorAll('.project-event').length === 5`)
  await page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))`)
  await page.evaluate(`Promise.all(document.getAnimations().filter(animation => animation.effect && Number.isFinite(animation.effect.getComputedTiming().endTime)).map(animation => animation.finished.catch(() => undefined)))`)
}

async function revealCard(page: Page, refresh = false) {
  const viewport = await page.evaluate(`(() => {
    const root = document.querySelector('.workspace__scroll')
    const rect = root.getBoundingClientRect()
    return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2, distance: root.scrollHeight }
  })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]), distance: (decodeNumber)(record["distance"]) } })
  await page.wheel(viewport.x, viewport.y, 0, -viewport.distance)
  await wait(page, `document.querySelector('.workspace__scroll').scrollTop <= 1 && !!document.querySelector('[aria-label="Jump to latest"]')`)
  await page.evaluate(`(() => {
    document.querySelector('.project-event a').scrollIntoView({block:'center',behavior:'instant'})
    ${refresh ? "return window.transcriptRefresh()" : ""}
  })()`)
  await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
}

test("Project card reading survives a snapshot arriving during scroll positioning", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1440, 900)
    await openCards(page, "light")
    await revealCard(page, true)
    const target = await page.evaluate(`(() => {
      const link = document.querySelector('.project-event a')
      const rect = link.getBoundingClientRect()
      const root = document.querySelector('.workspace__scroll').getBoundingClientRect()
      return { hit: link.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2)),
        inside: rect.top >= root.top && rect.bottom <= root.bottom,
        reading: !!document.querySelector('[aria-label="Jump to latest"]') }
    })()`)
    expect(target).toEqual({ hit: true, inside: true, reading: true })
  } finally { await page.close() }
}, 90_000)

const cases = (["light", "dark"] as const).flatMap((theme) => [1440, 1024, 1023, 640, 639, 390, 359].map((width) => ({ theme, width })))

test.each(cases)("Project cards use bounded full-width previews at $width in $theme", async ({ theme, width }) => {
  const page = await browser!.openPage()
  try {
    if (width < 640) await page.setMobileViewport(width, 900)
    if (width >= 640) await page.setViewport(width, 900)
    await openCards(page, theme)
    expect(await page.evaluate(`innerWidth`)).toBe(width)
    if (process.env.YCODING_CARD_CAPTURE_DIR) await Bun.write(`${process.env.YCODING_CARD_CAPTURE_DIR}/${theme}-${width}.png`, Buffer.from(await page.screenshot(), "base64"))
    const measured = await page.evaluate(`(() => {
      const rect = e => e.getBoundingClientRect()
      return { overflow: document.documentElement.scrollWidth - innerWidth, cards: [...document.querySelectorAll('.project-event')].map(card => {
        const title = rect(card.querySelector('strong'))
        const status = rect(card.querySelector('.project-event__status') || card.querySelectorAll(':scope > span')[1])
        const action = rect(card.querySelector('a'))
        const preview = card.querySelector('.project-event__excerpt')
        const style = getComputedStyle(card)
        const box = rect(card)
        const excerpt = preview && rect(preview)
        const header = Math.max(title.bottom, status.bottom, action.bottom)
        return { event: card.dataset.event, preview: !!preview && !!preview.textContent, contained: card.scrollWidth <= card.clientWidth,
          width: excerpt?.width || 0, available: card.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight),
          height: excerpt?.height || 0, line: preview ? parseFloat(getComputedStyle(preview).lineHeight) : 0,
          below: !preview || !preview.textContent || excerpt.top >= header - 1,
          action: action.left >= title.right && action.left >= status.right && action.right <= box.right,
          compact: box.height <= header - box.top + (excerpt?.height || 0) + parseFloat(style.paddingBottom) + 8 }
      }) }
    })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeNumber)(record["overflow"]), cards: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, event: (decodeString)(record["event"]), preview: (decodeBoolean)(record["preview"]), contained: (decodeBoolean)(record["contained"]), width: (decodeNumber)(record["width"]), available: (decodeNumber)(record["available"]), height: (decodeNumber)(record["height"]), line: (decodeNumber)(record["line"]), below: (decodeBoolean)(record["below"]), action: (decodeBoolean)(record["action"]), compact: (decodeBoolean)(record["compact"]) } }))(record["cards"]) } })
    expect(measured.overflow).toBeLessThanOrEqual(0)
    expect(measured.cards.map(card => card.event)).toEqual(["completed", "failed", "interrupted", "question", "escalated"])
    for (const card of measured.cards) {
      expect(card.contained).toBe(true)
      expect(card.action).toBe(true)
      expect(card.below).toBe(true)
      expect(card.compact).toBe(true)
      if (card.event === "interrupted") expect(card.preview).toBe(false)
      if (!card.preview) continue
      expect(card.width).toBeGreaterThanOrEqual(card.available * 0.95)
      expect(card.height).toBeLessThanOrEqual(card.line * 3 + 1)
    }
    const link = `.project-event a`
    await revealCard(page)
    if (await page.evaluate(`matchMedia('(hover:hover)').matches`)) {
      await page.mouse("mouseMoved", 0, 0)
      expect(await page.evaluate(`document.querySelector('${link}').matches(':hover')`)).toBe(false)
      const target = await page.evaluate(`(() => {
        const link = document.querySelector('${link}')
        const r = link.getBoundingClientRect()
        const x = r.x + r.width / 2, y = r.y + r.height / 2
        const hit = document.elementFromPoint(x, y)
        const ancestors = []
        for (let node = link; node; node = node.parentElement) {
          const rect = node.getBoundingClientRect()
          ancestors.push({ tag: node.tagName, class: node.className, x: rect.x, y: rect.y, width: rect.width, height: rect.height, scrollTop: node.scrollTop, scrollHeight: node.scrollHeight, clientHeight: node.clientHeight })
        }
        return { x, y, hit: link.contains(hit), element: hit ? hit.tagName + '.' + hit.className : null, ancestors }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, x: (decodeNumber)(record["x"]), y: (decodeNumber)(record["y"]), hit: (decodeBoolean)(record["hit"]), element: (decodeNullable(decodeString))(record["element"]), ancestors: (decodeArray((value: unknown) => value))(record["ancestors"]) } })
      if (!target.hit) throw new Error(`Project link is not hit-testable: ${JSON.stringify(target)}`)
      expect(target.hit).toBe(true)
      await page.mouse("mouseMoved", target.x, target.y)
      await wait(page, `document.querySelector('${link}').matches(':hover')`)
      if (process.env.YCODING_CARD_CAPTURE_DIR) await Bun.write(`${process.env.YCODING_CARD_CAPTURE_DIR}/${theme}-${width}-hover.png`, Buffer.from(await page.screenshot(), "base64"))
    }
    await page.pressKey("Tab", "Tab", 9)
    await page.evaluate(`document.querySelector('${link}').focus()`)
    expect(await page.evaluate(`document.activeElement.matches('${link}')`)).toBe(true)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Open session Coordinate-the-release-train-checkout-api-migration-and-rollout-notes-for-every-region")
    expect(await page.evaluate(`(() => { const s = getComputedStyle(document.activeElement); return s.outlineStyle !== 'none' || s.boxShadow !== 'none' })()`)).toBe(true)
    if (process.env.YCODING_CARD_CAPTURE_DIR) await Bun.write(`${process.env.YCODING_CARD_CAPTURE_DIR}/${theme}-${width}-focus.png`, Buffer.from(await page.screenshot(), "base64"))
    await page.pressKey("Enter", "Enter", 13)
    await wait(page, `new URL(location.href).searchParams.get('session_id') === 'ses_card_0'`)
  } finally { await page.close() }
}, 90_000)
