import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdir } from "node:fs/promises"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4398
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 60; index++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/transcript.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 1440, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("File-change transcript fixture did not start")
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

test("shows one prompt segment's file counts after its last assistant and expands recorded patches in split or unified layout", async () => {
  const page = await browser!.openPage()
  try {
    await mkdir(new URL("../../../.cache/tmp/", import.meta.url), { recursive: true })
    for (const theme of ["light", "dark"] as const) for (const width of [1440, 820, 390]) {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?file-changes=captured&theme=${theme}`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.file-change-card')`); attempt++) await Bun.sleep(50)
      const collapsed = await page.evaluate(`(() => {
        const card = document.querySelector('.file-change-card');
        return { cards: document.querySelectorAll('.file-change-card').length,
          attached: !!document.querySelector('[data-message-id="msg_latest"] .file-change-card') && !document.querySelector('[data-message-id="msg_earlier"] .file-change-card'),
          title: card?.querySelector('.file-change-card__title')?.textContent ?? '',
          counts: card?.querySelector('.file-change-card__totals')?.textContent ?? '',
          rowsHidden: getComputedStyle(card.querySelector('.file-change-card__files')).display === 'none',
          summaryExpanded: card?.querySelector('.file-change-card__summary')?.getAttribute('aria-expanded') ?? '',
          height: card.getBoundingClientRect().height }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, cards: (decodeNumber)(record["cards"]), attached: (decodeBoolean)(record["attached"]), title: (decodeString)(record["title"]), counts: (decodeString)(record["counts"]), rowsHidden: (decodeBoolean)(record["rowsHidden"]), summaryExpanded: (decodeString)(record["summaryExpanded"]), height: (decodeNumber)(record["height"]) } })
      expect({ ...collapsed, height: collapsed.height <= 56 }).toEqual({ cards: 1, attached: true, title: "4 files changed", counts: "+5 −3", rowsHidden: true, summaryExpanded: "false", height: true })
      const geometry = await page.evaluate(`(() => { const card = document.querySelector('.file-change-card').getBoundingClientRect(); const item = document.querySelector('.file-change-card').closest('.transcript-navigation__item'), box = item.getBoundingClientRect(), style = getComputedStyle(item); return { left: card.left, right: card.right, columnLeft: box.left + parseFloat(style.paddingLeft), columnRight: box.right - parseFloat(style.paddingRight) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), columnLeft: (decodeNumber)(record["columnLeft"]), columnRight: (decodeNumber)(record["columnRight"]) } })
      expect(Math.abs(geometry.left - geometry.columnLeft)).toBeLessThanOrEqual(1)
      expect(Math.abs(geometry.right - geometry.columnRight)).toBeLessThanOrEqual(1)
      expect(await page.evaluate(`(() => { const button = document.querySelector('.file-change-card__summary'); return document.getElementById(button.getAttribute('aria-controls')) === document.querySelector('.file-change-card__files') })()`)).toBe(true)

      await page.evaluate(`document.querySelector('.file-change-card__summary').click()`)
      expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card__file-toggle')].filter(row => row.getBoundingClientRect().height >= 44).length`)).toBe(4)
      expect(await page.evaluate(`document.querySelector('.file-change-card__summary').getAttribute('aria-expanded')`)).toBe("true")
      await page.evaluate(`document.querySelector('.file-change-card__file-toggle').click()`)
      const opened = await page.evaluate(`(() => {
        const card = document.querySelector('.file-change-card');
        const region = card.querySelector('.file-change-card__diff');
        const removed = region.querySelector('.file-change-card__line--removed');
        const added = region.querySelector('.file-change-card__line--added');
        return { label: region.textContent.includes('Latest change') ? 'Latest change' : '',
          expanded: card.querySelector('.file-change-card__file-toggle').getAttribute('aria-expanded'),
          split: getComputedStyle(region.querySelector('.file-change-card__split')).display !== 'none',
          unified: getComputedStyle(region.querySelector('.file-change-card__unified')).display !== 'none',
          oldLine: region.querySelector('.file-change-card__line--removed .file-change-card__number')?.textContent?.trim() ?? '',
          newLine: region.querySelector('.file-change-card__line--added .file-change-card__number')?.textContent?.trim() ?? '',
          tinted: !!removed && !!added && getComputedStyle(removed).backgroundColor !== getComputedStyle(added).backgroundColor,
          noPageOverflow: document.documentElement.scrollWidth <= innerWidth }
      })()`)
      expect(opened).toMatchObject({ label: "Latest change", expanded: "true", split: width >= 768, unified: width < 768, oldLine: "1", newLine: "1", tinted: true, noPageOverflow: true })
      expect(await page.evaluate(`(() => { const card = document.querySelector('.file-change-card'); const button = card.querySelector('.file-change-card__file-toggle'); return document.getElementById(button.getAttribute('aria-controls'))?.getAttribute('aria-label')?.includes('Latest change') === true && getComputedStyle(card.querySelector('.file-change-card__directory')).color !== getComputedStyle(card.querySelector('.file-change-card__basename')).color })()`)).toBe(true)

      await page.evaluate(`document.querySelectorAll('.file-change-card__file-toggle')[1].click()`)
      const long = await page.evaluate(`(() => { const diff = document.querySelectorAll('.file-change-card__diff')[1], box = diff.getBoundingClientRect(), shown = (element) => !!element && element.getClientRects().length > 0 && element.getBoundingClientRect().left < box.right && element.getBoundingClientRect().right <= box.right + 1, heading = [...diff.querySelectorAll('.file-change-card__pane-heading')].find(item => item.textContent.trim() === 'New'); return { scrolls: diff.scrollWidth > diff.clientWidth, newVisible: shown(heading) && shown(diff.querySelector('.file-change-card__split .file-change-card__line--added')), pageOverflow: document.documentElement.scrollWidth > innerWidth } })()`)
      if (width >= 768) expect(long).toEqual({ scrolls: false, newVisible: true, pageOverflow: false })
      else expect(long).toMatchObject({ scrolls: true, pageOverflow: false })
      await page.evaluate(`document.querySelector('.file-change-card').scrollIntoView({ block: 'start' })`)
      await Bun.write(new URL(`../../../.cache/tmp/file-changes-${theme}-${width}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))

      await page.evaluate(`document.querySelector('.file-change-card__file-toggle').focus()`)
      expect(await page.evaluate(`document.activeElement === document.querySelector('.file-change-card__file-toggle')`)).toBe(true)
      await page.pressKey(" ", "Space", 32)
      expect(await page.evaluate(`document.querySelector('.file-change-card__file-toggle').getAttribute('aria-expanded')`)).toBe("false")
    }
  } finally { await page.close() }
}, 60_000)

test("holds captured changes until the selected Session stops running", async () => {
  const page = await browser!.openPage()
  const openFixture = async (query: string) => {
    await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?${query}`)
    const ready = `typeof window.setFileChangeStatus === "function" && !!document.querySelector('[data-message-id="msg_latest"]')`
    for (let attempt = 0; attempt < 100 && !await page.evaluate(ready, decodeBoolean); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(ready, decodeBoolean)).toBe(true)
  }
  try {
    await openFixture("file-changes=captured&status=running")
    expect(await page.evaluate(`document.querySelectorAll('.file-change-card').length`)).toBe(0)
    await page.evaluate(`window.setFileChangeStatus("idle")`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_latest"] .file-change-card')`); attempt++) await Bun.sleep(50)
    expect(await page.evaluate(`!!document.querySelector('[data-message-id="msg_latest"] .file-change-card')`)).toBe(true)

    await openFixture("file-changes=captured&status=interrupted")
    expect(await page.evaluate(`!!document.querySelector('[data-message-id="msg_latest"] .file-change-card')`)).toBe(true)

    await openFixture("file-changes=segments&status=running")
    expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card')].map(card => card.closest('[data-message-id]').getAttribute('data-message-id'))`)).toEqual(["msg_first_reply"])
    await openFixture("file-changes=segments&status=idle")
    expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card')].map(card => card.closest('[data-message-id]').getAttribute('data-message-id'))`)).toEqual(["msg_first_reply", "msg_latest"])
  } finally { await page.close() }
}, 20_000)

test("retains the segment summary and explains when a recorded patch cannot be rendered", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?file-changes=unavailable`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.file-change-card')`); attempt++) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.file-change-card__summary').click()`)
    await page.evaluate(`document.querySelector('.file-change-card__file-toggle').click()`)
    expect(await page.evaluate(`document.querySelector('.file-change-card__totals')?.textContent?.trim() ?? ''`)).toBe("+3 −2")
    expect(await page.evaluate(`document.querySelector('.file-change-card__diff')?.textContent?.trim() ?? ''`)).toBe("Latest changeDiff unavailable for this file.")
  } finally { await page.close() }
}, 20_000)

test("shows no card for a segment without edits and a child-only capture", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?file-changes=no-edits`)
    expect(await page.evaluate(`document.querySelectorAll('.file-change-card').length`)).toBe(0)
    await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?file-changes=child-only`)
    expect(await page.evaluate(`document.querySelector('.file-change-card__title')?.textContent ?? ''`)).toBe("1 file changed")
    expect(await page.evaluate(`document.querySelector('.file-change-card__totals')?.textContent ?? ''`)).toBe("+2 −1")
  } finally { await page.close() }
}, 20_000)

test("expands every grouped patch behind one path and sums only those displayed changes", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?file-changes=repeated`)
    expect(await page.evaluate(`document.querySelector('.file-change-card__totals')?.textContent ?? ''`)).toBe("+3 −2")
    await page.evaluate(`document.querySelector('.file-change-card__summary').click()`)
    await page.evaluate(`document.querySelector('.file-change-card__file-toggle').click()`)
    expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card__diff-label')].map(item => item.querySelector('span').textContent)`)).toEqual(["Change 1", "Change 2"])
    expect(await page.evaluate(`document.querySelector('.file-change-card__diff')?.textContent ?? ''`)).toContain("after second")
  } finally { await page.close() }
}, 20_000)

test("keeps every captured file, path, and count reachable from one compact summary at each width", async () => {
  const page = await browser!.openPage()
  try {
    for (const [width, height] of [[320, 640], [390, 844], [430, 932], [768, 1024], [1440, 900]] as const) for (const theme of ["light", "dark"] as const) {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?file-changes=captured&theme=${theme}`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.file-change-card')`); attempt++) await Bun.sleep(50)
      const state = () => page.evaluate(`(() => {
        const card = document.querySelector('.file-change-card'), summary = card.querySelector('.file-change-card__summary')
        const rows = [...card.querySelectorAll('.file-change-card__file-toggle')].filter(row => row.getBoundingClientRect().height > 0)
        return { height: card.getBoundingClientRect().height, name: summary.textContent.replace(/\\s+/g, ' ').trim(), expanded: summary.getAttribute('aria-expanded'),
          rows: rows.length, paths: rows.map(row => row.querySelector('.file-change-card__path').getAttribute('data-tooltip')),
          titled: rows.every(row => row.textContent.includes(row.querySelector('.file-change-card__basename').textContent)),
          overflow: document.documentElement.scrollWidth > innerWidth, summaryHeight: summary.getBoundingClientRect().height }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), name: (decodeString)(record["name"]), expanded: (decodeString)(record["expanded"]), rows: (decodeNumber)(record["rows"]), paths: (decodeArray(decodeString))(record["paths"]), titled: (decodeBoolean)(record["titled"]), overflow: (decodeBoolean)(record["overflow"]), summaryHeight: (decodeNumber)(record["summaryHeight"]) } })
      const collapsed = await state()
      expect(collapsed.expanded).toBe("false")
      expect(collapsed.rows).toBe(0)
      expect(collapsed.height, `${width}px collapsed card height`).toBeLessThanOrEqual(56)
      expect(collapsed.summaryHeight).toBeGreaterThanOrEqual(28)
      expect(collapsed.name).toBe("4 files changed+5 −3")
      await page.evaluate(`document.querySelector('.file-change-card__summary').click()`)
      const open = await state()
      expect(open.expanded).toBe("true")
      expect(open.rows).toBe(4)
      expect(open.paths.every((path) => path.length > 0)).toBe(true)
      expect(open.titled).toBe(true)
      expect(open.overflow).toBe(false)
      expect(await page.evaluate(`[...document.querySelectorAll('.file-change-card__file-toggle')].every(row => { const name = row.querySelector('.file-change-card__basename'); return name.scrollWidth <= name.clientWidth + 1 && name.getBoundingClientRect().right <= row.getBoundingClientRect().right + 1 })`)).toBe(true)
      await page.evaluate(`document.querySelector('.file-change-card__file-toggle').click()`)
      expect(await page.evaluate(`(() => { const path = document.querySelector('.file-change-card__file-toggle .file-change-card__path'); return path.scrollWidth <= path.clientWidth + 1 && path.textContent === path.getAttribute('data-tooltip') })()`)).toBe(true)
      await page.evaluate(`document.querySelector('.file-change-card__file-toggle').click()`)
      await page.evaluate(`document.querySelector('.file-change-card__summary').click()`)
      expect((await state()).expanded).toBe("false")
    }
  } finally { await page.close() }
}, 90_000)
