import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, type Page } from "./cdp"
import { editor, element, idle, named, screen, tap, typeText } from "./phone-connected-actions"

const port = 4877
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
const origin = `http://127.0.0.1:${port}`
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 100 && !(await ready()); index++) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

async function ready() { return fetch(`${origin}/verify/remote.html`).then((response) => response.ok, () => false) }
async function wait(page: Page, expression: string, timeout = 12_000) {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    if (await page.evaluate(`Boolean(${expression})`)) return
    await Bun.sleep(50)
  }
  throw new Error(`Condition did not settle: ${expression}`)
}
const frames = (page: Page, count = 4) => page.evaluate(`new Promise(resolve => { let left=${count}; const tick=()=>--left ? requestAnimationFrame(tick) : resolve(true); requestAnimationFrame(tick) })`)
const point = async (page: Page, selector: string, dx = 0.5, dy = 0.5) => {
  const at = decodeRecord(await page.evaluate(`(() => { const r = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return { x: r.x + r.width * ${dx}, y: r.y + r.height * ${dy} } })()`))
  return { x: decodeNumber(at["x"]), y: decodeNumber(at["y"]) }
}
async function clickAt(page: Page, x: number, y: number) {
  await page.mouse("mouseMoved", x, y)
  await page.mouse("mousePressed", x, y)
  await page.mouse("mouseReleased", x, y)
}
async function click(page: Page, selector: string, dx = 0.5, dy = 0.5) {
  const at = await point(page, selector, dx, dy)
  await clickAt(page, at.x, at.y)
}
const model = { providerID: "openai", id: "gpt-6" }
const userRow = (id: string, text: string, created: number) => ({ id, type: "user", text, time: { created, consumed: created + 1 } })
const assistantRow = (id: string, content: readonly unknown[], created: number) => ({ id, type: "assistant", agent: "god", model, content, time: { created, completed: created + 1 } })
const textPart = (text: string) => ({ type: "text", text })
const url = (extra = "") => `${origin}/verify/remote.html?view=chat&team=two&transcriptProbe=1${extra}`

async function open(page: Page, width = 1440, height = 900) {
  await page.setViewport(width, height)
  await page.setReducedMotion(true)
  await page.navigate(url())
  await wait(page, `document.querySelector('[data-message-id="probe_tail"]') !== null && typeof window.remoteSetSentMessages === 'function'`, 42_000)
  await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0' })()`)
  await frames(page)
}
async function inject(page: Page, rows: readonly unknown[], ready: string) {
  await page.evaluate(`window.remoteSetSentMessages(${JSON.stringify(rows)}).then(() => true)`)
  await wait(page, ready)
  await frames(page, 6)
}

const richMarkdown = [
  "Intro with [docs](https://example.com/docs), https://example.org/bare, src/probe.ts:3:7 and docs/missing.md:12. Slash command /help and ratio 1/2.5 stay text.",
  "",
  "| Name | Count |",
  "| :--- | ---: |",
  "| alpha | 12 |",
  "| beta | 3 |",
  "",
  "```ts",
  "const a = 1",
  "  const b = 2",
  "```",
  "",
  "Outro line.",
].join("\n")
const richRows = [userRow("msg_ask", "Show me the table", 1), assistantRow("probe_reply_4", [textPart(richMarkdown)], 3)]
const richReady = `document.querySelector('[data-message-id="probe_reply_4"] .transcript-md table') !== null`

const mapRows = [1, 2, 3].flatMap((turn) => [userRow(`msg_map_${turn}`, `map prompt ${turn}`, turn * 10), assistantRow(`probe_map_reply_${turn}`, [textPart(Array.from({ length: 40 }, (_, line) => `reply ${turn} line ${line}`).join("\n\n"))], turn * 10 + 2)])
const shown = (selector: string) => `(() => { const node = document.querySelector(${JSON.stringify(selector)}); if (!node) return false; const box = node.getBoundingClientRect(); return box.width > 0 && box.height > 0 && getComputedStyle(node).visibility === 'visible' })()`
const returnButton = '.transcript-navigation__controls--visible [aria-label="Return to previous position"]'
const messageMenu = (id: string) => `[data-message-id="${id}"] [data-message-menu]`
const actions = 'dialog[open][aria-label="Message actions"]'

async function openPhoneActions(page: Page, id: string, text: string) {
  await tap(page, element(messageMenu(id)))
  await wait(page, `${element(actions + " .phone-excerpt")}?.innerText === ${JSON.stringify(text)}`)
  await idle(page)
  expect(await page.evaluate(`${named("Copy message", actions)}?.disabled`)).toBe(false)
}

async function closePhoneActions(page: Page, id: string) {
  await page.pressEscape()
  await wait(page, `!${element(actions)} && document.activeElement === ${element(messageMenu(id))}`)
}

describe("windowed history navigation", () => {
  const top = '.transcript-navigation__controls button[aria-label="Jump to top"]'
  const field = ".conversation-find__field"
  const notice = `document.querySelector('.conversation-find__status')?.textContent`
  const visible = (n: number) => `(() => {
    const row = document.querySelector('[data-message-id="msg_history_${n}"]')?.getBoundingClientRect()
    const root = document.querySelector('.workspace__scroll').getBoundingClientRect()
    const finder = document.querySelector('.conversation-find')?.getBoundingClientRect()
    return !!row && row.bottom > (finder?.bottom ?? root.top) && row.top < root.bottom
  })()`
  const history = async (page: Page) => {
    await page.setReducedMotion(true)
    await page.navigate(`${origin}/verify/remote.html?view=chat&team=two&historyProbe=1`)
    await wait(page, `!!document.querySelector('${top}') && ${visible(764)}`, 42_000)
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
    await frames(page, 8)
  }
  const search = async (page: Page, query: string) => {
    await page.evaluate(`document.querySelector('.transcript-navigation__controls button[aria-label="Find in conversation"]').focus({ preventScroll: true })`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await wait(page, `document.activeElement?.matches('${field}')`)
    await page.evaluate(`(() => { const item = document.querySelector('${field}'); item.value = '${query}'; item.dispatchEvent(new Event('input', { bubbles: true })) })()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await wait(page, `window.requestLog.some(r => r.operation === 'session.snapshot' && r.input?.search === '${query}') && !document.querySelector('.conversation-find button[type=submit]').disabled`)
    await frames(page, 20)
  }

  test("from Latest an evicted hit stays visible below Find, Older match ends and Escape dismisses", async () => {
    const page = await browser!.openPage()
    try {
      await history(page)
      await search(page, "heavy 40")
      expect(await page.evaluate(`[${notice}, ${visible(82)}, document.activeElement.matches('${field}')]`)).toEqual(["Match shown.", true, true])
      await click(page, ".conversation-find button[type=submit]")
      await wait(page, `${notice} === 'No older match.'`)
      expect(await page.evaluate(visible(82))).toBe(true)
      await page.pressEscape()
      await wait(page, `!document.querySelector('${field}')`)
      await frames(page, 8)
      expect(await page.evaluate(visible(82))).toBe(true)
      await page.evaluate(`document.querySelector('.transcript-navigation__controls button[aria-label="Jump to latest"]').click()`)
      await wait(page, visible(764))
      expect(await page.evaluate(`window.requestLog.filter(r => r.operation === 'session.snapshot' && r.input?.after).length`)).toBe(0)
    } finally { await page.close() }
  }, 60_000)

  test("a refused search names the error without moving off Latest", async () => {
    const page = await browser!.openPage()
    try {
      await history(page)
      await search(page, "unavailable")
      expect(await page.evaluate(notice)).toContain("History temporarily unavailable")
      expect(await page.evaluate(visible(764))).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("Top overtakes a slow older page and its late answer cannot move the reader", async () => {
    const page = await browser!.openPage()
    try {
      await history(page)
      const root = await point(page, ".workspace__scroll")
      await page.wheel(root.x, root.y, 0, -100_000)
      await wait(page, `window.requestLog.some(r => r.operation === 'session.snapshot' && r.input?.before === 'msg_history_665')`)
      await page.wheel(root.x, root.y, 0, 340)
      await wait(page, `!!document.querySelector('${top}')`)
      await page.evaluate(`document.querySelector('${top}').focus({ preventScroll: true })`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await frames(page, 8)
      const reads = await page.evaluate(`window.requestLog.filter(r => r.operation === 'session.snapshot' && r.input?.oldest).length`)
      await page.evaluate(`window.releaseHistoryPage()`)
      await frames(page, 20)
      expect([reads, await page.evaluate(visible(1))]).toEqual([1, true])
    } finally { await page.close() }
  }, 60_000)
})

describe("a turn opened from the Prompt map page", () => {
  for (const [width, height] of [[1440, 900], [950, 816], [375, 812]] as const) {
    test(`at ${width}px the reader can return to where they were${width < 1024 ? ", copy the prompt and fork at it" : ""}`, async () => {
      const page = await browser!.openPage()
      try {
        const phone = width < 768
        if (phone) await page.setCoarsePointer(true)
        await open(page, width, height)
        await inject(page, mapRows, `document.querySelector('[data-message-id="probe_map_reply_3"]') !== null`)
        const reader = element(phone ? ".phone__scroll" : ".workspace__scroll")
        const scrollTop = `${reader}.scrollTop`
        await wait(page, `(() => { const root = ${reader}; return root.scrollHeight - root.clientHeight - root.scrollTop <= 2 })()`)
        const before = decodeNumber(await page.evaluate(scrollTop))
        expect(before).toBeGreaterThan(40)
        if (phone) {
          await tap(page, named("Run details", ".phone__header"))
          await wait(page, named("Find in conversation", "dialog[open]"))
          await idle(page)
          await tap(page, named("Find in conversation", "dialog[open]"))
          await wait(page, `${screen} === 'find'`)
          await idle(page)
          await tap(page, element('input[aria-label="Find in conversation"]'))
          await typeText(page, "map prompt")
          await wait(page, `document.querySelectorAll('.pd-rows button.phone-row').length === 3`)
          await tap(page, named("map prompt 1", ".pd-rows"))
        } else {
          await page.evaluate(`location.hash = '#screen/78'`)
          await wait(page, `document.querySelectorAll('.session-tool-page__rows button').length >= 3`)
          await page.evaluate(`[...document.querySelectorAll('.session-tool-page__rows button')].find((row) => row.textContent.includes('map prompt 1')).click()`)
        }
        await wait(page, `(() => { const row = document.querySelector('[data-message-id="msg_map_1"]'); if (!row) return false; const root = ${reader}.getBoundingClientRect(), box = row.getBoundingClientRect(); return box.bottom > root.top && box.top < root.bottom })()`)
        const back = phone ? '.phone__header [aria-label="Back"]' : returnButton
        await wait(page, shown(back))
        await frames(page, 30)
        if (phone) {
          expect(await page.evaluate(`document.activeElement === ${element(messageMenu("msg_map_1"))}`)).toBe(true)
          await openPhoneActions(page, "msg_map_1", "map prompt 1")
          expect(await page.evaluate(shown(`${actions} [aria-label="Fork here"]`))).toBe(true)
          expect(await page.evaluate(`${named("Fork here", actions)}.disabled`)).toBe(false)
          await closePhoneActions(page, "msg_map_1")
          await tap(page, element(back))
          await wait(page, `${screen} === 'find' && document.querySelector('input[aria-label="Find in conversation"]')?.value === 'map prompt'`)
          await idle(page)
        } else if (width < 1024) {
          await wait(page, shown('.transcript-navigation__rail [aria-label="Copy prompt"]'))
          expect(await page.evaluate(shown('.transcript-navigation__rail [aria-label="Fork at prompt"]'))).toBe(true)
          expect(await page.evaluate(`document.querySelector('.transcript-navigation__rail [aria-label="Fork at prompt"]').disabled`)).toBe(false)
          expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Go to prompt: map prompt 1")
        }
        await click(page, back)
        await wait(page, `document.querySelector('[data-message-id="probe_map_reply_3"]') && Math.abs(${scrollTop} - ${before}) < 40`)
        await frames(page, 6)
        expect(await page.evaluate(shown(phone ? '[aria-label="Jump to latest"]' : returnButton))).toBe(false)
        expect(Math.abs(decodeNumber(await page.evaluate(scrollTop)) - before)).toBeLessThan(40)
      } finally {
        await page.close()
      }
    }, 90_000)
  }
})

describe("native selection and canonical copy", () => {
  test("a drag selection across virtualized rows keeps every row between its ends mounted while the edge scrolls the transcript", async () => {
    const page = await browser!.openPage()
    try {
      await open(page, 1440, 560)
      await wait(page, `document.querySelector('.workspace__scroll').scrollTop > 500`)
      const scroller = decodeRecord(await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'), box = root.getBoundingClientRect(); return { x: (box.left + box.right) / 2, y: (box.top + box.bottom) / 2, bottom: box.bottom - Number.parseFloat(getComputedStyle(root).paddingBottom) } })()`))
      await page.wheel(decodeNumber(scroller["x"]), decodeNumber(scroller["y"]), 0, -20_000)
      await wait(page, `document.querySelector('.workspace__scroll').scrollTop === 0`)
      await frames(page, 6)
      const start = await point(page, `li[data-index="1"] .transcript-md p`, 0.1, 0.5)
      const edge = decodeNumber(scroller["bottom"]) - 12
      await page.mouse("mouseMoved", start.x, start.y)
      await page.mouse("mousePressed", start.x, start.y)
      await page.mouse("mouseMoved", start.x + 40, start.y + 40, true)
      await page.mouse("mouseMoved", start.x + 40, edge, true)
      const startedAt = decodeNumber(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`))
      for (let step = 0; step < 16; step++) {
        await page.mouse("mouseMoved", start.x + 40 + (step % 2), edge - (step % 2), true)
        await Bun.sleep(60)
      }
      expect(decodeNumber(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`))).toBeGreaterThan(startedAt + 150)
      for (let step = 0; step < 3; step++) await page.wheel(start.x + 40, edge, 0, 1_500)
      await Bun.sleep(300)
      const end = decodeRecord(await page.evaluate(`(() => { const limit = ${edge} - 24; const paragraph = [...document.querySelectorAll('li[data-index] .transcript-md p')].filter((node) => node.getBoundingClientRect().bottom < limit && node.getBoundingClientRect().top > 120).at(-1); const box = paragraph.getBoundingClientRect(); return { x: box.left + 200, y: box.top + box.height / 2 } })()`))
      await page.mouse("mouseMoved", decodeNumber(end["x"]), decodeNumber(end["y"]), true)
      await frames(page, 6)
      const state = decodeRecord(await page.evaluate(`(() => {
        const selection = getSelection()
        const index = (node) => { const row = (node instanceof Element ? node : node?.parentElement)?.closest('[data-index]'); return row ? Number(row.dataset.index) : -1 }
        const anchor = index(selection.anchorNode), focus = index(selection.focusNode)
        const mounted = [...document.querySelectorAll('li[data-index]')].map((row) => Number(row.dataset.index))
        return { collapsed: selection.isCollapsed, anchor, focus, anchorConnected: selection.anchorNode?.isConnected === true, between: Array.from({ length: Math.max(0, focus - anchor + 1) }, (_, offset) => anchor + offset).every((row) => mounted.includes(row)) }
      })()`))
      const selected = decodeString(await page.evaluate(`getSelection().toString()`))
      await page.mouse("mouseReleased", decodeNumber(end["x"]), decodeNumber(end["y"]))
      for (const part of [3, 6, 9]) expect(selected).toContain(`Investigate part ${part}`)
      expect(decodeBoolean(state["collapsed"])).toBe(false)
      expect(decodeNumber(state["anchor"])).toBe(1)
      expect(decodeNumber(state["focus"])).toBeGreaterThan(15)
      expect(decodeBoolean(state["anchorConnected"])).toBe(true)
      expect(decodeBoolean(state["between"])).toBe(true)
      const settled = decodeNumber(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`))
      await frames(page, 12)
      expect(decodeNumber(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`))).toBe(settled)
    } finally { await page.close() }
  }, 90_000)

  test("an active selection at the bottom keeps the reading position while output streams in", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await wait(page, `document.querySelector('.workspace__scroll').scrollTop > 500`)
      await frames(page, 6)
      await page.evaluate(`(() => { const reply = [...document.querySelectorAll('[data-message-id^="probe_reply_"] p')].at(-1); getSelection().selectAllChildren(reply) })()`)
      await frames(page, 4)
      const before = decodeNumber(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`))
      await page.evaluate(`window.transcriptDelta('\\n' + 'Streaming output grows live. '.repeat(120))`)
      await frames(page, 12)
      expect(decodeNumber(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`))).toBe(before)
      expect(decodeBoolean(await page.evaluate(`getSelection().isCollapsed`))).toBe(false)
      expect(decodeBoolean(await page.evaluate(`document.querySelector('[aria-label="Jump to latest"]') !== null`))).toBe(true)
      await page.evaluate(`document.querySelector('[aria-label="Jump to latest"]').click()`)
      await wait(page, `(() => { const root = document.querySelector('.workspace__scroll'); return root.scrollHeight - root.clientHeight - root.scrollTop <= 2 })()`)
      await page.evaluate(`getSelection().removeAllRanges()`)
      await page.evaluate(`window.transcriptDelta('\\n' + 'Streaming output grows live. '.repeat(120))`)
      await frames(page, 8)
      expect(decodeNumber(await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); return root.scrollHeight - root.clientHeight - root.scrollTop })()`))).toBeLessThanOrEqual(2)
    } finally { await page.close() }
  }, 60_000)

  test("a wheel scroll away from the bottom keeps the reader's row while output streams in", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await wait(page, `document.querySelector('.workspace__scroll').scrollTop > 500`)
      const scroller = decodeRecord(await page.evaluate(`(() => { const box = document.querySelector('.workspace__scroll').getBoundingClientRect(); return { x: (box.left + box.right) / 2, y: (box.top + box.bottom) / 2 } })()`))
      await page.wheel(decodeNumber(scroller["x"]), decodeNumber(scroller["y"]), 0, -700)
      await frames(page, 10)
      await page.evaluate(`(() => { const box = document.querySelector('.workspace__scroll').getBoundingClientRect(); const row = [...document.querySelectorAll('li[data-message-id]')].find((item) => item.getBoundingClientRect().top >= box.top + 8); window.readingRow = row; window.readingTop = row.getBoundingClientRect().top })()`)
      await page.evaluate(`window.transcriptDelta('\\n' + 'Streaming output grows live. '.repeat(120))`)
      await frames(page, 12)
      expect(decodeNumber(await page.evaluate(`Math.abs(window.readingRow.getBoundingClientRect().top - window.readingTop)`))).toBeLessThanOrEqual(1)
      expect(decodeBoolean(await page.evaluate(`document.querySelector('[aria-label="Jump to latest"]') !== null`))).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("native copy yields canonical Markdown for whole tables and code and cell text for partial tables, without decorations", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await inject(page, richRows, richReady)
      await page.evaluate(`(() => {
        window.copied = []
        const original = DataTransfer.prototype.setData
        DataTransfer.prototype.setData = function (type, text) { window.copied.push({ type, text }); return original.call(this, type, text) }
        window.addEventListener('copy', (event) => { window.copyPrevented = event.defaultPrevented })
      })()`)
      const copied = async () => decodeArray((value: unknown) => decodeRecord(value))(await page.evaluate(`window.copied.splice(0)`)).map((entry) => decodeString(entry["text"]))
      const select = (script: string) => page.evaluate(`(() => { const message = document.querySelector('[data-message-id="probe_reply_4"]'); const md = message.querySelector('.transcript-md'); const range = document.createRange(); ${script}; getSelection().removeAllRanges(); getSelection().addRange(range) })()`)

      await select(`range.selectNodeContents(md)`)
      await page.copySelection()
      await wait(page, `window.copied.length > 0`)
      expect(await copied()).toEqual([[
        "Intro with docs, https://example.org/bare, src/probe.ts:3:7 and docs/missing.md:12. Slash command /help and ratio 1/2.5 stay text.",
        "",
        "| Name | Count |",
        "| :--- | ---: |",
        "| alpha | 12 |",
        "| beta | 3 |",
        "",
        "```ts",
        "const a = 1",
        "  const b = 2",
        "```",
        "",
        "Outro line.",
      ].join("\n")])

      await select(`range.selectNode(md.querySelector('.transcript-md__table'))`)
      await page.copySelection()
      await wait(page, `window.copied.length > 0`)
      expect(await copied()).toEqual(["| Name | Count |\n| :--- | ---: |\n| alpha | 12 |\n| beta | 3 |"])

      await select(`range.selectNode(md.querySelector('.transcript-md__code'))`)
      await page.copySelection()
      await wait(page, `window.copied.length > 0`)
      expect(await copied()).toEqual(["```ts\nconst a = 1\n  const b = 2\n```"])

      await select(`const cells = md.querySelectorAll('tbody td'); range.setStart(cells[0].firstChild, 0); range.setEnd(cells[2].firstChild, 4)`)
      await page.copySelection()
      await frames(page, 4)
      expect(await copied()).toEqual([])
      expect(decodeBoolean(await page.evaluate(`window.copyPrevented`))).toBe(false)
      const partial = decodeString(await page.evaluate(`getSelection().toString()`))
      expect(partial).toContain("alpha")
      expect(partial).toContain("beta")
      expect(partial).not.toContain("Copy table")
      expect(partial).not.toContain("---")

      await select(`const code = md.querySelector('.transcript-md__code'); range.setStart(md.querySelector('p').firstChild, 0); range.setEnd(code.querySelector('code'), 1)`)
      const decorated = decodeString(await page.evaluate(`getSelection().toString()`))
      expect(decorated).toContain("const")
      expect(decorated).not.toContain("Copy code")
      expect(decorated).not.toContain("Wrap lines")
      expect(decorated).not.toContain("Copy table")
    } finally { await page.close() }
  }, 60_000)
})

describe("message actions", () => {
  const queuedText = "Queued **markdown** text"
  const queuedRow = { editRevision: 0, id: "msg_queued", sessionID: "ses_fixture", admittedSeq: 9, timeCreated: Date.now(), type: "user", delivery: "queue", data: { text: queuedText } }
  const rows = [userRow("msg_sent", "Dispatched prompt", 1), assistantRow("probe_reply_4", [textPart("Agent **reply** with `code`")], 3)]
  const bubble = (id: string) => `[data-message-id="${id}"] .transcript-message__bubble-text p`
  const copy = (id: string) => `[data-message-id="${id}"] .transcript-message__copy`
  const undo = (id: string) => `[data-message-id="${id}"] [aria-label="Undo queued message"]`
  const edit = (id: string) => `[data-message-id="${id}"] [aria-label="Edit queued message"]`
  const noMenu = `document.querySelector('.message-action-overlay, [role="menu"][aria-label="Message actions"]') === null`
  const stubClipboard = (page: Page, mode: "ok" | "fail") => page.evaluate(`(() => {
    window.written = []
    navigator.clipboard.writeText = (text) => ${mode === "ok" ? "{ window.written.push(text); return Promise.resolve() }" : "Promise.reject(new Error('blocked'))"}
    document.execCommand = () => false
  })()`)
  const operations = async (page: Page) => decodeArray((value: unknown) => decodeRecord(value))(await page.evaluate(`window.remotePendingOperations.map((entry) => ({ operation: entry.operation, messageID: entry.input?.messageID }))`))
  const queue = async (page: Page) => {
    await inject(page, rows, `document.querySelector('[data-message-id="msg_sent"]') !== null`)
    await page.evaluate(`window.remoteSetPendingInputs(${JSON.stringify([queuedRow])}).then(() => true)`)
    await wait(page, `document.querySelector('[data-message-id="msg_queued"]') !== null`)
  }

  test("a click on a reply or prompt opens no menu and each message's copy icon writes its Markdown", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await inject(page, richRows.slice(0, 1).concat([assistantRow("probe_reply_4", [textPart(`${richMarkdown}\n\nAgent **reply**`)], 3)]), richReady)
      await stubClipboard(page, "ok")
      await click(page, `[data-message-id="probe_reply_4"] .transcript-md > p:last-of-type`, 0.5, 0.5)
      await click(page, `[data-message-id="msg_ask"] .transcript-message__bubble-text p`, 0.5, 0.5)
      await frames(page, 4)
      expect(decodeBoolean(await page.evaluate(noMenu))).toBe(true)
      await click(page, copy("probe_reply_4"))
      await wait(page, `window.written.length === 1`)
      await click(page, copy("msg_ask"))
      await wait(page, `window.written.length === 2`)
      const written = decodeArray(decodeString)(await page.evaluate(`window.written`))
      expect(written[0]).toBe(`${richMarkdown}\n\nAgent **reply**`)
      expect(written[1]?.length).toBeGreaterThan(0)
      expect(decodeBoolean(await page.evaluate(noMenu))).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("a refused clipboard write marks the copy icon failed without opening anything", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await inject(page, rows, `document.querySelector('[data-message-id="msg_sent"]') !== null`)
      await stubClipboard(page, "fail")
      await click(page, copy("msg_sent"))
      await wait(page, `document.querySelector(${JSON.stringify(copy("msg_sent"))}).dataset.state === 'failed'`)
      expect(decodeBoolean(await page.evaluate(noMenu))).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("pending edits require a revision and preserve the editor after promotion races without retrying", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await queue(page)
      await page.evaluate(`window.remoteSetPendingInputs(${JSON.stringify([{ ...queuedRow, editRevision: undefined }])}).then(() => true)`)
      await wait(page, `!document.querySelector(${JSON.stringify(edit("msg_queued"))}) && !!document.querySelector(${JSON.stringify(undo("msg_queued"))})`)
      await page.evaluate(`window.remoteSetPendingInputs(${JSON.stringify([queuedRow])}).then(() => true)`)
      await click(page, ".pending-tray__toggle")
      await wait(page, `document.querySelector('.pending-tray__item [aria-label="Edit queued message"]')`)
      await click(page, '.pending-tray__item [aria-label="Edit queued message"]')
      await wait(page, `document.activeElement?.matches('.pending-tray__editor')`)
      await page.evaluate(`window.remoteStaleInput('msg_queued'); document.activeElement.value = 'Keep my changes'; document.activeElement.dispatchEvent(new Event('input', { bubbles: true }))`)
      await click(page, '[aria-label="Save queued message"]')
      await wait(page, `document.querySelector('.pending-tray__editor')?.value === 'Keep my changes' && document.querySelector('[aria-label="Save queued message"]')?.disabled && !document.querySelector('[data-message-id="msg_queued"]')`)
      expect(await operations(page)).toEqual([{ operation: "session.pending.edit", messageID: "msg_queued" }])
      await click(page, '[aria-label="Cancel queued edit"]')
      expect(await operations(page)).toHaveLength(1)
    } finally { await page.close() }
  }, 60_000)

  test("a lost edit receipt refreshes the same queued row without replay and keeps the unsaved editor", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await queue(page)
      await click(page, edit("msg_queued"))
      await wait(page, `document.activeElement?.matches('.pending-tray__editor')`)
      await page.evaluate(`window.remoteLosePendingReceipt('msg_queued'); document.activeElement.value = 'Already saved'; document.activeElement.dispatchEvent(new Event('input', { bubbles: true }))`)
      await click(page, '[aria-label="Save queued message"]')
      await wait(page, `document.querySelector('[data-message-id="msg_queued"]')?.innerText.includes('Already saved') && document.querySelector('.pending-tray__note') && document.querySelector('[aria-label="Save queued message"]')?.disabled`)
      expect(await page.evaluate(`document.querySelector('.pending-tray__editor').value`)).toBe("Already saved")
      expect(await operations(page)).toEqual([{ operation: "session.pending.edit", messageID: "msg_queued" }])
      await click(page, '[aria-label="Cancel queued edit"]')
      await click(page, edit("msg_queued"))
      await wait(page, `document.activeElement?.matches('.pending-tray__editor')`)
      await page.evaluate(`document.activeElement.value = 'Next edit'; document.activeElement.dispatchEvent(new Event('input', { bubbles: true }))`)
      await click(page, '[aria-label="Save queued message"]')
      await wait(page, `!document.querySelector('.pending-tray__editor')`)
      expect(await page.evaluate(`window.remotePendingOperations.map(entry => entry.input.expectedRevision)`)).toEqual([0, 1])
    } finally { await page.close() }
  }, 60_000)

  test("Undo and Edit icons appear only on a queued message and Undo removes it only after session.pending.remove succeeds", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await queue(page)
      expect(decodeBoolean(await page.evaluate(`document.querySelector(${JSON.stringify(undo("msg_sent"))}) === null && document.querySelector(${JSON.stringify(edit("msg_sent"))}) === null`))).toBe(true)
      await click(page, bubble("msg_queued"))
      await frames(page, 4)
      expect(decodeBoolean(await page.evaluate(noMenu))).toBe(true)
      expect(await operations(page)).toEqual([])
      const sizes = decodeArray((value: unknown) => decodeNumber(value))(await page.evaluate(`[${JSON.stringify(undo("msg_queued"))}, ${JSON.stringify(edit("msg_queued"))}].flatMap((selector) => { const r = document.querySelector(selector).getBoundingClientRect(); return [r.width, r.height] })`))
      expect(sizes.every((size) => size >= 32)).toBe(true)
      await click(page, undo("msg_queued"))
      await wait(page, `document.querySelector('[data-message-id="msg_queued"]') === null`)
      expect(await operations(page)).toEqual([{ operation: "session.pending.remove", messageID: "msg_queued" }])
    } finally { await page.close() }
  }, 60_000)

  test("a message the device already dispatched is never reported as withdrawn", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await queue(page)
      await page.evaluate(`window.remoteStaleInput('msg_queued')`)
      await click(page, undo("msg_queued"))
      await wait(page, `window.remotePendingOperations.length === 1`)
      await frames(page, 8)
      expect(await operations(page)).toEqual([{ operation: "session.pending.remove", messageID: "msg_queued" }])
      const outcome = decodeString(await page.evaluate(`document.querySelector('[data-message-id="msg_queued"] [role="alert"]')?.textContent ?? (document.querySelector('[data-message-id="msg_queued"]') === null ? 'settled' : '')`))
      expect(outcome === "settled" || outcome === "That input is no longer pending.").toBe(true)
      expect(decodeString(await page.evaluate(`document.body.innerText`))).not.toMatch(/withdrawn|undone/i)
    } finally { await page.close() }
  }, 60_000)

  for (const width of [1440, 390]) for (const theme of ["dark", "light"]) test(`Edit changes only the selected pending message and preserves the composer draft at ${width} ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      const phone = width === 390
      if (phone) await page.setCoarsePointer(true)
      await open(page, width, width === 390 ? 844 : 900)
      await page.evaluate(`document.documentElement.dataset.theme = '${theme}'`)
      await queue(page)
      const draft = phone ? editor : ".composer-resident .composer__input"
      await wait(page, `${element(draft)} !== null`)
      await frames(page)
      const output = process.env.YCODING_WEB_CAPTURE_DIR
      const stem = `${output}/delivery-${width}-${theme}`
      if (output) await Bun.write(`${stem}-queued.png`, Buffer.from(await page.screenshot(), "base64"))
      if (phone) {
        expect(await page.evaluate(`Array.from(document.querySelectorAll('.phone-message[data-kind="user"]'), row => [row.closest('[aria-label="You"]')?.ariaLabel ?? row.querySelector('[aria-label="You"]')?.ariaLabel, row.innerText.includes('YOU'), !!row.querySelector('[data-message-menu]')])`)).toEqual([["You",false,true],["You",false,true]])
        for (const [id, text] of [["msg_sent", "Dispatched prompt"], ["msg_queued", queuedText]] as const) {
          await openPhoneActions(page, id, text)
          await closePhoneActions(page, id)
        }
      } else {
        expect(await page.evaluate(`Array.from(document.querySelectorAll('.transcript-message--user'), row => [row.ariaLabel, row.innerText.includes('YOU'), !!row.querySelector('.transcript-message__copy')])`)).toEqual([["You",false,true],["You",false,true]])
      }
      await click(page, draft)
      for (const character of "draft") await page.pressKey(character, "Key", character.charCodeAt(0), character)
      const pending = '[data-pending-id="msg_queued"]'
      if (phone) {
        await idle(page)
        await tap(page, named("Review queued prompt", '[data-message-id="msg_queued"]'))
        await wait(page, `${named("Edit pending message", pending)}?.disabled === false`)
        await idle(page)
        await tap(page, named("Edit pending message", pending))
      } else await click(page, edit("msg_queued"))
      const field = phone ? `${pending} textarea[aria-label="Pending message"]` : '.pending-tray__editor'
      await wait(page, `document.activeElement?.matches('${field}') && document.activeElement.value === ${JSON.stringify(queuedText)}`)
      expect(await operations(page)).toEqual([])
      await page.evaluate(`document.activeElement.value = 'Changed text'; document.activeElement.dispatchEvent(new Event('input', { bubbles: true }))`)
      if (phone) {
        await tap(page, named("Save edit", pending))
        await wait(page, `!${element(field)} && ${element(pending + " .pd-prose")}?.innerText === 'Changed text'`)
        await tap(page, named("Back", ".phone__header"))
        await idle(page)
      } else await click(page, '[aria-label="Save queued message"]')
      await wait(page, `!${element(field)} && document.querySelector('[data-message-id="msg_queued"]')?.innerText.includes('Changed text')`)
      expect(await page.evaluate(`window.remotePendingOperations`)).toEqual([{ operation: "session.pending.edit", sessionID: "ses_fixture", input: { messageID: "msg_queued", expectedRevision: 0, text: "Changed text" } }])
      expect(await page.evaluate(`${element(draft)}.value`)).toBe("draft")
      expect(await page.evaluate(`document.querySelector('[data-message-id="msg_sent"]').innerText`)).toContain("Dispatched prompt")
      await frames(page)
      if (output) await Bun.write(`${stem}-edited.png`, Buffer.from(await page.screenshot(), "base64"))
    } finally { await page.close() }
  }, 60_000)
})

describe("transcript links and tool display", () => {
  const overlay = `.message-action-overlay`
  const reply = `[data-message-id="probe_reply_4"]`

  test("web links open safely in a new tab and never open the overlay", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await inject(page, richRows, richReady)
      const links = decodeArray((value: unknown) => decodeRecord(value))(await page.evaluate(`[...document.querySelectorAll('${reply} .transcript-md a')].map((link) => ({ href: link.href, target: link.target, rel: link.rel, text: link.textContent }))`))
      expect(links.map((link) => link["href"])).toEqual(["https://example.com/docs", "https://example.org/bare"])
      for (const link of links) {
        expect(link["target"]).toBe("_blank")
        expect(decodeString(link["rel"])).toContain("noopener")
      }
      await page.evaluate(`window.activated = []; window.addEventListener('click', (event) => { const link = event.target.closest('a'); if (link) { window.activated.push(link.href); event.preventDefault() } }, true)`)
      await wait(page, `(() => { const link = document.querySelector('${reply} .transcript-md a'); const box = link.getBoundingClientRect(); return document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2)?.closest('a') === link })()`)
      await click(page, `${reply} .transcript-md a`)
      await frames(page, 4)
      expect(decodeArray(decodeString)(await page.evaluate(`window.activated`))).toEqual(["https://example.com/docs"])
      expect(decodeBoolean(await page.evaluate(`document.querySelector('${overlay}') === null`))).toBe(true)
      expect(decodeString(await page.evaluate(`document.querySelector('${reply} .transcript-md p').textContent`))).toContain("Slash command /help and ratio 1/2.5 stay text.")
      expect(decodeBoolean(await page.evaluate(`[...document.querySelectorAll('${reply} [data-file-ref]')].every((node) => !/help|1\\/2\\.5/.test(node.textContent))`))).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("a file reference previews the Session file or opens captured Changes without the overlay", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await inject(page, richRows, richReady)
      const refs = decodeArray(decodeString)(await page.evaluate(`[...document.querySelectorAll('${reply} [data-file-ref]')].map((node) => node.dataset.fileRef)`))
      expect(refs).toEqual(["/workspace/ycoding/src/probe.ts:3:7", "/workspace/ycoding/docs/missing.md:12"])

      await click(page, `${reply} [data-file-ref="/workspace/ycoding/docs/missing.md:12"]`)
      await wait(page, `document.querySelector('.transcript-file-preview pre') !== null`)
      expect(decodeString(await page.evaluate(`document.querySelector('.transcript-file-preview pre').textContent`))).toBe("Synthetic file content")
      expect(decodeBoolean(await page.evaluate(`document.querySelector('${overlay}') === null`))).toBe(true)
      expect(decodeBoolean(await page.evaluate(`document.querySelector('.rl-pane-tab[data-tab="changes"] [role="tab"][aria-selected="true"]') === null`))).toBe(true)

      await page.evaluate(`document.querySelector('${reply} [data-file-ref="/workspace/ycoding/src/probe.ts:3:7"]').focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `document.querySelector('.rl-pane-tab[data-tab="changes"] [role="tab"][aria-selected="true"]') !== null`)
      expect(decodeString(await page.evaluate(`document.querySelector('.transcript-link-toast').textContent`))).toContain("Opened /workspace/ycoding/src/probe.ts:3:7 in Changes")
      expect(decodeBoolean(await page.evaluate(`document.querySelector('${overlay}') === null`))).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("an absolute path outside the Session directory in a user message opens through the Session read", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      const path = "/Users/fixture/Downloads/skydive_ycoding_blueprint.md"
      const link = `[data-message-id="msg_outside"] [data-file-ref="${path}"]`
      await inject(page, [userRow("msg_outside", `Plan from ${path} please`, 1)], `document.querySelector('${link}') !== null`)
      await click(page, link)
      await wait(page, `document.querySelector('.transcript-file-preview pre') !== null || document.body.textContent.includes('Choose file on this device')`)
      expect(decodeString(await page.evaluate(`document.querySelector('.transcript-file-preview pre')?.textContent ?? document.querySelector('.transcript-link-toast')?.textContent ?? ''`))).toBe("# Skydive blueprint")
      expect(decodeBoolean(await page.evaluate(`document.body.textContent.includes('Choose file on this device')`))).toBe(false)
      expect(await page.evaluate(`window.requestLog.filter(r => r.operation === 'session.file.read').map(r => r.input.path)`)).toEqual([path])
    } finally { await page.close() }
  }, 60_000)

  test("a failed Session read offers an explicitly selected browser file without executing HTML", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await inject(page, [assistantRow("probe_local", [textPart("Open /outside/missing.txt")], 3)], `document.querySelector('[data-message-id="probe_local"] [data-file-ref]') !== null`)
      await click(page, `[data-message-id="probe_local"] [data-file-ref]`)
      await wait(page, `document.querySelector('[data-message-id="probe_local"] input[type=file]') !== null`)
      await page.evaluate(`(() => { const input = document.querySelector('[data-message-id="probe_local"] input[type=file]'); const files = new DataTransfer(); files.items.add(new File(['<script>parent.exposed = true</script>'], 'report.html', { type: 'text/html' })); input.files = files.files; input.dispatchEvent(new Event('change', { bubbles: true })); })()`)
      await wait(page, `document.querySelector('[data-message-id="probe_local"] .transcript-file-preview a[download]') !== null`)
      expect(decodeString(await page.evaluate(`document.querySelector('[data-message-id="probe_local"] .transcript-file-preview').textContent`))).toContain("Selected on this device: report.html")
      expect(decodeBoolean(await page.evaluate(`window.exposed === true || document.querySelector('[data-message-id="probe_local"] iframe') !== null`))).toBe(false)
    } finally { await page.close() }
  }, 60_000)

  test("an interactive artifact resolves report resources in isolation and restores the link without host launch", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      const link = '[data-message-id="probe_report"] [data-file-ref]'
      await inject(page, [assistantRow("probe_report", [textPart("[Report](results/index.html)")], 3)], `document.querySelector('${link}') !== null`)
      await page.evaluate(`window.reports = []; window.addEventListener('message', e => { if (e.data?.report) window.reports.push(e.data) }); document.querySelector('${link}').focus()`)
      const top = await page.evaluate(`document.querySelector('${link}').getBoundingClientRect().top`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await frames(page)
      expect(await page.evaluate(`!!document.querySelector('.artifact-preview')`)).toBe(true)
      await wait(page, `window.reports.length === 1`)
      expect(await page.evaluate(`window.reports[0]`)).toEqual({ report: true, isolated: true, blocked: true, color: "rgb(18, 52, 86)" })
      expect(await page.evaluate(`document.querySelector('.artifact-preview iframe').getAttribute('sandbox')`)).toBe("allow-scripts")
      expect(await page.evaluate(`document.querySelector('${link}').getBoundingClientRect().top`)).toBe(top)
      await click(page, '.artifact-preview [aria-label="Refresh preview"]')
      await wait(page, `window.reports.length === 2`)
      expect(await page.evaluate(`window.requestLog.some(r => r.operation === 'session.file.open' || r.input?.resource?.includes('private'))`)).toBe(false)
      await page.pressKey("Escape", "Escape", 27)
      await wait(page, `!document.querySelector('.artifact-preview')`)
      expect(await page.evaluate(`document.activeElement === document.querySelector('${link}')`)).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("a large audio artifact supports seeking without a whole-file read", async () => {
    const page = await browser!.openPage()
    try {
      await open(page, 390, 844)
      const link = '[data-message-id="probe_sound"] [data-file-ref]'
      await inject(page, [assistantRow("probe_sound", [textPart("[Audio](results/sound.wav)")], 3)], `document.querySelector('${link}') !== null`)
      await click(page, link)
      await wait(page, `document.querySelector('.artifact-preview audio')?.duration > 130`)
      await page.evaluate(`document.querySelector('.artifact-preview audio').currentTime = 130`)
      await wait(page, `document.querySelector('.artifact-preview audio').currentTime >= 130 && !document.querySelector('.artifact-preview audio').seeking`)
      expect(await page.evaluate(`window.requestLog.some(r => r.operation === 'session.artifact.read' && r.input.offset > 4194304)`)).toBe(true)
      expect(await page.evaluate(`window.requestLog.some(r => r.operation === 'session.file.read' || r.input?.length > 1048576)`)).toBe(false)
      expect(await page.evaluate(`document.querySelector('.artifact-preview').scrollWidth <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }, 60_000)

  test("an evidence folder link opens a paginated 312-item browser with filters, inline image, trace download and isolated report without local picker or host launch", async () => {
    const page = await browser!.openPage()
    try {
      await open(page, 390, 844)
      const link = '[data-message-id="probe_evidence"] [data-file-ref]'
      await inject(page, [assistantRow("probe_evidence", [textPart("Review ~/.ycoding/data/tasks/ses_fixture/evidence-run4/ (312 items).")], 3)], `document.querySelector('${link}') !== null`)
      await click(page, link)
      await wait(page, `document.querySelector('.artifact-preview iframe') !== null`)
      await click(page, '.artifact-preview [aria-label="Back to folder"]')
      await wait(page, `document.querySelector('.artifact-preview__summary')?.textContent?.includes('Showing 50 of 312 items')`)
      expect(await page.evaluate(`document.querySelectorAll('.artifact-preview__row').length`)).toBe(50)
      expect(await page.evaluate(`document.querySelector('.artifact-preview').scrollWidth <= innerWidth`)).toBe(true)
      expect(await page.evaluate(`document.body.textContent?.includes('Choose file on this device')`)).toBe(false)

      for (const count of [100, 150, 200, 250, 300, 312]) {
        await page.evaluate(`document.querySelector('.artifact-preview__more button').scrollIntoView({block: 'center', behavior: 'instant'})`)
        await frames(page)
        await click(page, '.artifact-preview__more button')
        await wait(page, `document.querySelectorAll('.artifact-preview__row').length === ${count}`)
      }
      expect(await page.evaluate(`new Set(Array.from(document.querySelectorAll('[data-artifact-entry]'), el => el.dataset.artifactEntry)).size`)).toBe(312)
      expect(await page.evaluate(`document.querySelector('.artifact-preview__more button') === null`)).toBe(true)
      await page.evaluate(`document.querySelector('.artifact-preview__folder').scrollTo({top: 0, behavior: 'instant'})`)
      await frames(page)
      await click(page, '[data-artifact-kind-filter="video"]')
      await wait(page, `document.querySelector('.artifact-preview__summary')?.textContent?.includes('Showing 28 of 28 items')`)
      await click(page, '[data-artifact-kind-filter="trace"]')
      await wait(page, `document.querySelector('.artifact-preview__summary')?.textContent?.includes('Showing 28 of 28 items')`)
      await click(page, '[data-artifact-entry="traces/trace-01.zip"]')
      await wait(page, `document.querySelector('.artifact-preview__fallback a[download="trace-01.zip"]') !== null`)
      await click(page, '.artifact-preview [aria-label="Back to folder"]')
      await wait(page, `document.querySelector('[data-artifact-folder="true"]') !== null`)

      await click(page, '[data-artifact-kind-filter="image"]')
      await wait(page, `document.querySelector('.artifact-preview__summary')?.textContent?.includes('Showing 50 of 256 items')`)
      await page.evaluate(`(() => { const input = document.querySelector('.artifact-preview__search input'); input.value = 'shot-256'; input.dispatchEvent(new Event('input', { bubbles: true })); })()`)
      await wait(page, `document.querySelector('[data-artifact-entry="screenshots/shot-256.png"]') !== null`)
      await click(page, '[data-artifact-entry="screenshots/shot-256.png"]')
      await wait(page, `document.querySelector('.artifact-preview__image img')?.naturalWidth === 1`)
      await click(page, '.artifact-preview [aria-label="Back to folder"]')
      await wait(page, `document.querySelector('[data-artifact-open-report="true"]') !== null`)

      await page.evaluate(`window.reports = []; window.addEventListener('message', e => { if (e.data?.report) window.reports.push(e.data) })`)
      await click(page, '[data-artifact-open-report="true"]')
      await wait(page, `window.reports.length === 1`)
      expect(await page.evaluate(`window.reports[0]`)).toEqual({ report: true, isolated: true, blocked: true, color: "rgb(18, 52, 86)" })
      expect(await page.evaluate(`window.requestLog.some(r => r.operation === 'session.file.open')`)).toBe(false)
      await page.pressKey("Escape", "Escape", 27)
      await wait(page, `document.querySelector('[data-artifact-folder="true"]') !== null`)
      await page.pressKey("Escape", "Escape", 27)
      await wait(page, `!document.querySelector('.artifact-preview')`)
    } finally { await page.close() }
  }, 60_000)

  const runtimeEvidence = process.env.YCODING_TEST_EVIDENCE_ENDPOINT
  if (runtimeEvidence) test("runtime evidence through the real connector plays and seeks on a narrow browser", async () => {
    const page = await browser!.openPage()
    try {
      await open(page, 390, 844)
      await page.evaluate(`window.runtimeEvidence = ${JSON.stringify(runtimeEvidence)}`)
      const link = '[data-message-id="probe_runtime"] [data-file-ref]'
      await inject(page, [assistantRow("probe_runtime", [textPart("Review ~/.ycoding/data/tasks/ses_real_connector/evidence-run4/")], 3)], `document.querySelector('${link}') !== null`)
      await click(page, link)
      await wait(page, `document.querySelector('.artifact-preview__summary')?.textContent?.includes('Showing 50 of 312 items')`)
      for (const count of [100, 150, 200, 250, 300, 312]) {
        await page.evaluate(`document.querySelector('.artifact-preview__more button').scrollIntoView({block: 'center', behavior: 'instant'})`)
        await frames(page)
        await click(page, '.artifact-preview__more button')
        await wait(page, `document.querySelectorAll('.artifact-preview__row').length === ${count}`)
      }
      expect(await page.evaluate(`new Set(Array.from(document.querySelectorAll('[data-artifact-entry]'), el => el.dataset.artifactEntry)).size`)).toBe(312)
      const video = '[data-artifact-entry="000.mp4"]'
      await page.evaluate(`document.querySelector('${video}').scrollIntoView({block:'center',behavior:'instant'})`)
      await frames(page)
      await click(page, video)
      await wait(page, `document.querySelector('.artifact-preview video')?.duration >= 23`)
      await page.evaluate(`(async () => {const video = document.querySelector('.artifact-preview video'); video.muted = true; await video.play(); return true})()`)
      await wait(page, `document.querySelector('.artifact-preview video').currentTime > 0.05`)
      await page.evaluate(`document.querySelector('.artifact-preview video').currentTime = 22`)
      await wait(page, `document.querySelector('.artifact-preview video').currentTime >= 22 && !document.querySelector('.artifact-preview video').seeking`)
      expect(await page.evaluate(`window.requestLog.some(r => r.operation === 'session.artifact.read' && r.input.offset > 8388608)`)).toBe(true)
      expect(await page.evaluate(`window.requestLog.some(r => r.operation === 'session.file.open' || r.operation === 'session.file.read' || r.input?.length > 1048576)`)).toBe(false)
      expect(await page.evaluate(`document.querySelector('.artifact-preview input[type=file]') === null`)).toBe(true)
      const clip = Bun.file(process.env.YCODING_TEST_EVIDENCE_CLIP!)
      const ranges = decodeArray(decodeArray(decodeNumber))(await page.evaluate(`window.requestLog.filter(r => r.operation === 'session.artifact.read' && r.input.resource === '000.mp4').map(r => [r.input.offset, r.input.length])`))
      const covered = new Uint8Array(clip.size)
      for (const pair of ranges) {
        const start = decodeNumber(pair[0])
        covered.fill(1, start, start + decodeNumber(pair[1]))
      }
      const distinct = covered.reduce((count, byte) => count + byte, 0)
      console.error(`Playback and seek requested ${distinct} distinct bytes of ${clip.size} over ${ranges.length} requests`)
      expect(distinct).toBeGreaterThan(0)
      expect(distinct).toBeLessThan(clip.size)
      const digest = await page.evaluate(`(async () => {
        const response = await fetch(document.querySelector('.artifact-preview a[download="000.mp4"]').href)
        const hash = await crypto.subtle.digest('SHA-256', await response.arrayBuffer())
        return Array.from(new Uint8Array(hash), byte => byte.toString(16).padStart(2, '0')).join('')
      })()`)
      expect(digest).toBe(new Bun.CryptoHasher("sha256").update(await clip.arrayBuffer()).digest("hex"))
    } finally { await page.close() }
  }, 60_000)

  test("managed artifact failure states show explicit expired, generating, missing, denied and same-size change notices without a local file picker", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      const cases = [
        ["probe_exp", "~/.ycoding/data/tasks/ses_fixture/expired-run/", "expired"],
        ["probe_gen", "~/.ycoding/data/tasks/ses_fixture/generating-run/", "generating"],
        ["probe_mis", "~/.ycoding/data/tasks/ses_fixture/missing-run/", "missing"],
        ["probe_den", "~/.ycoding/data/tasks/ses_fixture/denied-other/secret.txt", "denied"],
        ["probe_mut", "~/.ycoding/data/tasks/ses_fixture/mutated-file.txt", "changed"],
      ] as const
      for (const [id, ref, kind] of cases) {
        const link = `[data-message-id="${id}"] [data-file-ref]`
        await inject(page, [assistantRow(id, [textPart(`Check ${ref}`)], 3)], `document.querySelector('${link}') !== null`)
        await click(page, link)
        await wait(page, `document.querySelector('.artifact-preview__alert')?.getAttribute('data-error-kind') === '${kind}'`)
        expect(await page.evaluate(`document.body.textContent?.includes('Choose file on this device') || document.querySelector('.artifact-preview input[type=file]') !== null`)).toBe(false)
        await click(page, '.artifact-preview [aria-label="Close preview"]')
        await wait(page, `!document.querySelector('.artifact-preview')`)
      }
      expect(await page.evaluate(`window.requestLog.some(r => r.operation === 'session.file.open')`)).toBe(false)
    } finally { await page.close() }
  }, 60_000)

  test("an HTML link asks before opening it on the Session machine", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      await inject(page, [assistantRow("probe_html", [textPart("Open /outside/summary.html")], 3)], `document.querySelector('[data-message-id="probe_html"] [data-file-ref]') !== null`)
      await click(page, `[data-message-id="probe_html"] [data-file-ref]`)
      await wait(page, `document.querySelector('[data-message-id="probe_html"] .transcript-file-preview button') !== null`)
      expect(decodeNumber(await page.evaluate(`window.requestLog.filter((entry) => entry.operation === 'session.file.open').length`))).toBe(0)
      await click(page, `[data-message-id="probe_html"] .transcript-file-preview button`)
      await wait(page, `window.requestLog.some((entry) => entry.operation === 'session.file.open')`)
      expect(decodeRecord(await page.evaluate(`window.requestLog.find((entry) => entry.operation === 'session.file.open').input`))["path"]).toBe("/outside/summary.html")
      await wait(page, `document.querySelector('[data-message-id="probe_html"] .transcript-link-toast')?.textContent.includes('started its file opener')`)
    } finally { await page.close() }
  }, 60_000)

  test("tool rows show real status, source and duration, link their results and never fabricate success", async () => {
    const page = await browser!.openPage()
    try {
      await open(page)
      const tool = (id: string, name: string, state: Record<string, unknown>, executed?: boolean) => ({ type: "tool", id, name, ...(executed === undefined ? {} : { executed }), state, time: { created: 100, ran: 101, completed: state["status"] === "running" ? undefined : 2_601 } })
      await inject(page, [
        userRow("msg_ask", "Run the tools", 1),
        assistantRow("probe_reply_4", [
          tool("call_ok", "shell", { status: "completed", input: { command: "bun test" }, content: [{ type: "text", text: "see https://example.net/result and src/probe.ts:9" }] }),
          tool("call_mcp", "mcp__github__list_issues", { status: "completed", input: { repo: "ycoding" }, content: [{ type: "text", text: "3 issues" }] }),
          tool("call_hosted", "web_search", { status: "completed", input: { q: "ycoding" }, content: [{ type: "text", text: "hosted result" }] }, true),
          tool("call_run", "read", { status: "running", input: { path: "a.ts" }, content: [] }),
          tool("call_fail", "edit", { status: "error", input: { path: "b.ts" }, content: [], error: { type: "tool", message: "Patch failed near src/probe.ts:4" } }),
          tool("call_odd", "custom_op", { status: "queued_remote", content: [] }),
        ], 3),
      ], `document.querySelectorAll('${reply} .transcript-tool').length === 6`)
      const rows = decodeArray((value: unknown) => decodeRecord(value))(await page.evaluate(`[...document.querySelectorAll('${reply} .transcript-tool')].map((row) => ({ name: row.querySelector('.transcript-tool__name').textContent, status: row.querySelector('.transcript-tool__status').textContent, source: row.querySelector('.transcript-tool__source')?.textContent ?? '', tone: row.className }))`))
      expect(rows.map((row) => [row["name"], row["status"], row["source"]])).toEqual([
        ["bun test", "Completed · 2s", ""],
        ["Github · List Issues", "Completed · 2s", "MCP"],
        ["Web Search", "Completed · 2s", "Provider"],
        ["Read a.ts", "Running", ""],
        ["Edit b.ts", "Failed · 2s", ""],
        ["Custom Op", "queued_remote · 2s", ""],
      ])
      expect(decodeString(rows[5]!["tone"])).toContain("transcript-tool--attention")
      expect(decodeString(rows[4]!["tone"])).toContain("transcript-tool--error")

      await click(page, `${reply} .transcript-tool:nth-of-type(1) .transcript-tool__toggle`)
      await wait(page, `document.querySelector('${reply} .transcript-tool__content a') !== null`)
      expect(decodeString(await page.evaluate(`document.querySelector('${reply} .transcript-tool__content a').href`))).toBe("https://example.net/result")
      expect(decodeBoolean(await page.evaluate(`document.querySelector('${reply} .transcript-tool__content [data-file-ref]') !== null`))).toBe(true)
      expect(decodeString(await page.evaluate(`document.querySelector('${reply} .transcript-tool--error .transcript-tool__error').textContent`))).toContain("Patch failed near")
      expect(decodeBoolean(await page.evaluate(`document.querySelector('${reply} .transcript-tool--error .transcript-tool__error [data-file-ref]') !== null`))).toBe(true)
      expect(decodeBoolean(await page.evaluate(`document.querySelector('${overlay}') === null`))).toBe(true)
    } finally { await page.close() }
  }, 60_000)
})
