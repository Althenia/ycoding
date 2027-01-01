import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, until, type Page, decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeOptional, decodeRecord, decodeString } from "./cdp"
import { OPEN_SESSIONS_MORE } from "./workspace-controls"
import { element, idle, point } from "./phone-connected-actions"

async function openDestinations(page: Page) {
  await until(page, `!!document.querySelector('.phone[data-phone-screen="focus"] .phone-transcript')`)
  await page.evaluate(`(() => { const button = document.querySelector('.phone__heading'); button.focus(); button.click() })()`)
  await until(page, `!!document.querySelector('dialog.phone-sheet[open] button[aria-label="Find screens"]')`)
  await page.evaluate(`document.querySelector('dialog.phone-sheet[open] button[aria-label="Find screens"]').click()`)
  await until(page, `document.querySelectorAll('dialog.phone-sheet[open] .phone-shortcuts button').length === 6 && document.activeElement.matches('[aria-label="Search screens"]')`)
  await page.evaluate(`Promise.all(document.querySelector('dialog.phone-sheet[open] .overlay__surface').getAnimations().map(animation => animation.finished))`)
}

const port = 4397
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 60; i++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/transcript.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 390, 844)
      const warmup = await browser.openPage()
      try {
        await warmup.navigate(`http://127.0.0.1:${port}/verify/transcript.html?images=1`)
        await warmup.evaluate(`new Promise((resolve, reject) => { const until = performance.now() + 20000; const ready = () => { if (document.querySelector('.transcript-tool__toggle')) resolve(true); else if (performance.now() > until) reject(new Error('Transcript fixture did not render')); else requestAnimationFrame(ready) }; ready() })`)
        await warmup.setViewport(1440, 900)
        await warmup.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus`)
        await until(warmup, `!!document.querySelector('.transcript-message') && !!document.querySelector('.composer__row')`)
      } finally { await warmup.close() }
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Transcript fixture did not start")
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

describe("transcript rendering", () => {
  test("Web renders Markdown in prompts and notices and copies fenced code verbatim", async () => {
    const page = await browser!.openPage()
    try {
      await page.injectOnNewDocument(`Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async text => { window.copiedMarkdown = text; } } })`)
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?markdown`)
      await page.evaluate(`new Promise((resolve, reject) => { const until = performance.now() + 35000; const ready = () => { if (document.querySelector('[data-message-id="msg_markdown_tool"]')) resolve(true); else if (performance.now() >= until) reject(new Error('Markdown turns did not render')); else requestAnimationFrame(ready); }; ready(); })`)
      await page.evaluate(`(() => { for (const selector of ['.transcript-notice__toggle', '.transcript-tool__toggle[aria-expanded="false"]']) document.querySelector(selector)?.click(); })()`)
      expect(await page.evaluate(`Object.fromEntries([...document.querySelectorAll('[data-message-id^="msg_markdown_"]')].map(row => [row.dataset.messageId, row.querySelector('.transcript-md strong')?.textContent ?? '']))`, decodeRecord)).toEqual({ msg_markdown_user: "User emphasis", msg_markdown_system: "System emphasis", msg_markdown_goal: "Goal emphasis", msg_markdown_member: "Member emphasis", msg_markdown_excerpt: "Child emphasis", msg_markdown_tool: "Tool emphasis" })
      const code = `  const line = '${"longCode".repeat(90)}'\n\n    return line`
      expect(await page.evaluate(`(() => { const block = document.querySelector('.transcript-md__code'), pre = block.querySelector('pre'), code = pre.querySelector('code'), head = block.querySelector('.transcript-md__code-head'), copy = head.querySelector('[data-action="copy"]'); return { language: head.firstElementChild.textContent.trim(), label: copy.getAttribute("aria-label"), icon: !!copy.querySelector('svg'), mono: getComputedStyle(code).fontFamily.includes('JetBrains Mono'), text: code.textContent, selectable: [block.closest('.transcript-md'), pre, code].every(el => getComputedStyle(el).userSelect === 'text'), outerFits: [document.documentElement, block, block.closest('.transcript-message__bubble')].every(el => el.scrollWidth <= el.clientWidth), scrollsInside: pre.scrollWidth > pre.clientWidth && getComputedStyle(pre).overflowX === 'auto' }; })()`, decodeRecord)).toEqual({ language: "TypeScript", label: "Copy code", icon: true, mono: true, text: code, selectable: true, outerFits: true, scrollsInside: true })
      await page.evaluate(`document.querySelector('.transcript-md__code-head [data-action="copy"]').focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`window.copiedMarkdown`, decodeString)).toBe(code)
      expect(await page.evaluate(`document.querySelector('.transcript-md__code-head [data-action="copy"]').getAttribute("aria-label")`, decodeString)).toBe("Copied")
    } finally { await page.close() }
  }, 55_000)

  test("Focus prose and lists share the code block width in both themes", async () => {
    const page = await browser!.openPage()
    try {
      for (const width of [390, 1440]) for (const theme of ["light", "dark"]) {
        await page.setViewport(width, 900)
        await page.setReducedMotion(width === 390)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?theme=${theme}`)
        await page.evaluate(`new Promise((resolve, reject) => { const end = performance.now() + 10000; const ready = () => { if (document.querySelector('[data-message-id="msg_agent"] .transcript-message__text .transcript-md__code')) resolve(true); else if (performance.now() >= end) reject(new Error('Reply Markdown did not render')); else requestAnimationFrame(ready); }; ready(); })`)
        const measure = await page.evaluate(`document.fonts.ready.then(() => {
          const row = document.querySelector('[data-message-id="msg_agent"]')
          const nav = row.closest('.transcript-navigation')
          const track = nav.getBoundingClientRect()
          const left = track.left + parseFloat(getComputedStyle(row).paddingInlineStart)
          const right = track.right
          const md = row.querySelector('.transcript-message__text .transcript-md')
          const selectors = ['p', 'ul', 'ol', 'blockquote', 'hr', '.transcript-md__table', '.transcript-md__code']
          const blocks = selectors.flatMap(selector => {
            const nodes = md.querySelectorAll(':scope > ' + selector)
            if (!nodes.length) throw new Error('Missing reply block: ' + selector)
            return [...nodes]
          })
          const tools = [...row.querySelectorAll('.transcript-tool, .transcript-tool-group')].filter(node => !node.parentElement.closest('.transcript-tool-group'))
          if (!tools.length) throw new Error('Missing reply tools')
          const bounds = node => {
            const box = node.getBoundingClientRect()
            return { name: node.className || node.localName, left: box.left, right: box.right }
          }
          const boxes = [...blocks, ...tools].map(bounds)
          const fullWidth = right > left && boxes.every(box => Math.abs(box.left - left) <= 1 && Math.abs(box.right - right) <= 1)
          const scroll = nav.closest('.workspace__scroll')
          const start = scroll.getBoundingClientRect().left + scroll.clientLeft
          const end = start + scroll.clientWidth
          const outside = box => box.left < Math.max(0, start) || box.right > Math.min(innerWidth, end)
          const map = nav.querySelector('.transcript-navigation__rail')
          const rail = map?.getClientRects().length ? bounds(map) : null
          const railFits = rail ? rail.right > rail.left && rail.left >= right - 1 && !outside(rail) : innerWidth < 1024
          const user = nav.querySelector('[data-message-id="msg_user"] .transcript-message--user')
          const prompt = bounds(user)
          const bounded = prompt.left > left && prompt.right > prompt.left && Math.abs(prompt.right - right) <= 1
          const clips = boxes.some(outside) || outside(prompt) || [document.documentElement, scroll, row, md, user, ...blocks, ...tools].some(node => node.scrollWidth > node.clientWidth + 1)
          return { left, right, boxes, fullWidth, start, end, rail, railFits, prompt, bounded, clips }
        })`)
        expect(measure, `${width}px ${theme} ${JSON.stringify(measure)}`).toMatchObject({ fullWidth: true, railFits: true, bounded: true, clips: false })
        expect(decodeRecord(measure).boxes).toHaveLength(10)
        const dir = process.env.YCODING_WEB_CAPTURE_DIR
        if (dir) {
          const stem = `${dir}/focus-width-${width}-${theme}`
          await Bun.write(`${stem}.json`, JSON.stringify(measure))
          await Bun.write(`${stem}.png`, Buffer.from(await page.screenshot(), "base64"))
        }
      }
    } finally { await page.close() }
  }, 60_000)

  test("Markdown task checkboxes own their indicator and retain native checked, disabled and keyboard states", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"]) {
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?theme=${theme}`)
        for (let i = 0; i < 60 && !await page.evaluate(`document.querySelector('.transcript-md input[type=checkbox]') !== null`); i++) await Bun.sleep(50)
        const state = await page.evaluate(`(() => {
          const input = document.querySelector('.transcript-md input[type=checkbox]')
          const style = getComputedStyle(input)
          const mark = getComputedStyle(input, '::after')
          input.focus()
          return { type: input.type, checked: input.checked, disabled: input.disabled, focused: document.activeElement === input, appearance: style.appearance, width: input.getBoundingClientRect().width, border: style.borderTopStyle, mark: mark.content, markWidth: parseFloat(mark.width) || 0, sameInk: mark.borderTopColor === style.borderTopColor, label: input.closest('li').textContent.trim() }
        })()`, (value: unknown) => { const r = decodeRecord(value); return { type: decodeString(r.type), checked: decodeBoolean(r.checked), disabled: decodeBoolean(r.disabled), focused: decodeBoolean(r.focused), appearance: decodeString(r.appearance), width: decodeNumber(r.width), border: decodeString(r.border), mark: decodeString(r.mark), markWidth: decodeNumber(r.markWidth), sameInk: decodeBoolean(r.sameInk), label: decodeString(r.label) } })
        expect(state).toMatchObject({ type: "checkbox", checked: true, disabled: true, focused: false, appearance: "none", width: 16, border: "solid", mark: '""', markWidth: 8, sameInk: true, label: "Verified task" })
        await page.pressKey("Tab", "Tab", 9)
        await page.evaluate(`(() => { const input = document.querySelector('.transcript-md input[type=checkbox]'); input.disabled = false; input.focus() })()`)
        const focus = await page.evaluate(`(() => { const input = document.querySelector('.transcript-md input[type=checkbox]'); const style = getComputedStyle(input); return { focused: document.activeElement === input, visible: input.matches(':focus-visible'), outline: style.outlineStyle, width: parseFloat(style.outlineWidth) } })()`, (value: unknown) => { const r = decodeRecord(value); return { focused: decodeBoolean(r.focused), visible: decodeBoolean(r.visible), outline: decodeString(r.outline), width: decodeNumber(r.width) } })
        expect(focus).toEqual({ focused: true, visible: true, outline: "solid", width: 2 })
        await page.pressKey(" ", "Space", 32, " ")
        expect(await page.evaluate(`(() => { const input = document.querySelector('.transcript-md input[type=checkbox]'); return !input.checked && getComputedStyle(input, '::after').content === 'none' })()`)).toBe(true)
        await page.pressKey(" ", "Space", 32, " ")
        expect(await page.evaluate(`document.querySelector('.transcript-md input[type=checkbox]').checked`)).toBe(true)
        await page.evaluate(`document.querySelector('.transcript-md input[type=checkbox]').disabled = true`)
        await page.pressKey(" ", "Space", 32, " ")
        expect(await page.evaluate(`document.querySelector('.transcript-md input[type=checkbox]').checked`)).toBe(true)
      }
      await page.setForcedColors(true)
      expect(await page.evaluate(`(() => { const input = document.querySelector('.transcript-md input[type=checkbox]'); const mark = getComputedStyle(input, '::after'); return input.checked && input.disabled && mark.content === '""' && mark.borderTopStyle === 'solid' && parseFloat(mark.borderTopWidth) > 0 && mark.borderTopColor !== getComputedStyle(input).backgroundColor })()`)).toBe(true)
    } finally { await page.close() }
  }, 30_000)

  test("user messages retain receipts without prompt-cost summaries or breakdowns", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?costs&theme=${theme}`)
        for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_cost_known"] .transcript-message__receipt')`); i++) await Bun.sleep(50)
        for (const id of ["msg_cost_known", "msg_cost_partial", "msg_cost_unreported", "msg_cost_pending"]) {
          const row = await page.evaluate(`(() => { const row = document.querySelector('[data-message-id="${id}"]'); const article = row.querySelector('article'); const receipt = article.querySelector('.transcript-message__receipt'); return { costBlocks: row.querySelectorAll('.usage-unit-cost, [aria-label="Prompt cost"]').length, text: row.textContent, headCount: article.querySelectorAll(".transcript-message__head").length, receiptParent: receipt.closest('.transcript-message__meta').className, metaParent: receipt.closest('.transcript-message__meta').parentElement === article, receiptAfterBubble: !article.querySelector(".transcript-message__bubble") || !!(article.querySelector(".transcript-message__bubble").compareDocumentPosition(receipt) & Node.DOCUMENT_POSITION_FOLLOWING), receiptRole: receipt.getAttribute('role'), receiptLabel: receipt.getAttribute('aria-label') ?? '' } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, costBlocks: (decodeNumber)(record["costBlocks"]), text: (decodeString)(record["text"]), headCount: (decodeNumber)(record["headCount"]), receiptParent: (decodeString)(record["receiptParent"]), metaParent: (decodeBoolean)(record["metaParent"]), receiptAfterBubble: (decodeBoolean)(record["receiptAfterBubble"]), receiptRole: (decodeNullable(decodeString))(record["receiptRole"]), receiptLabel: (decodeString)(record["receiptLabel"]) } })
          expect(row.costBlocks).toBe(0)
          expect(row.text).not.toContain("Prompt cost")
          expect(row.text).not.toContain("Cost breakdown")
          expect(row.headCount).toBe(0)
          expect(row.receiptParent).toBe("transcript-message__meta")
          expect(row.metaParent).toBe(true)
          expect(row.receiptAfterBubble).toBe(true)
          expect(row.receiptRole).toBe("status")
          expect(row.receiptLabel).toBe(id === "msg_cost_pending" || id === "msg_cost_unreported" ? "Sent" : "Read by YCoding")
        }
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      }
    } finally { await page.close() }
  }, 30_000)

  test("a compaction that runs, completes or fails moves nothing in the conversation at phone and desktop sizes in both themes", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) for (const change of ["compactionUpdate", "compactionFail"]) {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?compaction=history&theme=${theme}`)
        for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_after"]')`); i++) await Bun.sleep(50)
        const shown = () => page.evaluate(`JSON.stringify([...document.querySelectorAll('.transcript-navigation__item')].map((row) => [row.dataset.messageId, Math.round(row.getBoundingClientRect().top), Math.round(row.getBoundingClientRect().height), row.textContent]))`, decodeString)
        await page.evaluate(`new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        const before = await shown()
        expect(before).toContain("msg_before")
        expect(before).toContain("msg_after")
        expect(before).not.toMatch(/cmp_|compact/i)
        await page.evaluate(`window.${change}()`)
        await page.evaluate(`new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
        expect(await shown()).toBe(before)
        expect(await page.evaluate(`document.documentElement.scrollWidth > innerWidth`)).toBe(false)
      }
    } finally { await page.close() }
  }, 30_000)

  test("keeps an oversized message in place while loading and offers retry after failure", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?oversized=1`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_big"]')`); i++) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('[data-message-id="msg_big"]')?.textContent ?? ''`)).toContain("Loading content")
      await page.evaluate(`document.querySelector('#fail-oversized').click()`)
      expect(await page.evaluate(`document.querySelector('[data-message-id="msg_big"]')?.textContent ?? ''`)).toContain("Content too large or unavailable")
      await page.evaluate(`document.querySelector('[data-message-id="msg_big"] button').click()`)
      expect(await page.evaluate(`document.querySelector('[data-message-id="msg_big"]')?.textContent ?? ''`)).toContain("Recovered full content")
    } finally { await page.close() }
  })
  test("shows an admitted oversized input as pending without a misleading retry", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?oversized=pending`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_big"]')`); i++) await Bun.sleep(50)
      const pending = await page.evaluate(`(() => { const row = document.querySelector('[data-message-id="msg_big"]'); return { text: row?.textContent ?? '', retry: Boolean(row?.querySelector('button')) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), retry: (decodeBoolean)(record["retry"]) } })
      expect(pending.text).toContain("Waiting for content")
      expect(pending.retry).toBe(false)
    } finally { await page.close() }
  })
  test("prepends older history near the top without moving the first visible row", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?history=1&theme=${theme}`)
        for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="prompt_6"]')`); i++) await Bun.sleep(50)
        await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel', { bubbles:true, deltaY:-300 })); root.scrollTop = 45 })()`)
        const before = await page.evaluate(`document.querySelector('[data-message-id="prompt_6"]').getBoundingClientRect().top`, decodeNumber)
        for (let i = 0; i < 80 && !await page.evaluate(`document.querySelector('.transcript-navigation__beginning')`); i++) await Bun.sleep(25)
        const after = await page.evaluate(`(() => ({ top: document.querySelector('[data-message-id="prompt_6"]').getBoundingClientRect().top, marker: Boolean(document.querySelector('.transcript-navigation__beginning')) }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeNumber)(record["top"]), marker: (decodeBoolean)(record["marker"]) } })
        expect(Math.abs(after.top - before)).toBeLessThanOrEqual(2)
        expect(after.marker).toBe(true)
        await page.evaluate(`document.querySelector('[aria-label="Jump to top"]').click()`)
        for (let i = 0; i < 60 && await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`, decodeNumber) > 8; i++) await Bun.sleep(20)
        expect(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`)).toBeLessThanOrEqual(8)
        await Bun.write(new URL(`../../../.cache/tmp/transcript-history-${theme}-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      }
    } finally { await page.close() }
  }, 30_000)

  for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) test(`renders image previews and an accessible lightbox in ${theme} at ${width}x${height}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width!, height!)
      await page.setReducedMotion(theme === "dark")
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?images=1&theme=${theme}`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-tool__toggle')`); i++) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.transcript-tool__toggle').click()`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img') && document.querySelector('[data-message-id="msg_image"] .transcript-image img')`); i++) await Bun.sleep(50)
      for (let i = 0; i < 40 && !await page.evaluate(`Boolean(document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img')?.complete)`); i++) await Bun.sleep(25)
      const images = await page.evaluate(`(() => { const img = document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img'); const user = document.querySelector('[data-message-id="msg_image"] .transcript-image img'); const box = img?.getBoundingClientRect(); return { lazy: img?.loading === 'lazy', alt: img?.alt ?? '', bounded: Boolean(box && box.width <= innerWidth && box.height <= 400), chip: Boolean(document.querySelector('.transcript-file')), loaded: Boolean(img?.complete && img.naturalWidth > 0), userLoaded: Boolean(user?.complete && user.naturalWidth > 0) } })()`)
      expect(images).toEqual({ lazy: true, alt: "plot.png", bounded: true, chip: true, loaded: true, userLoaded: true })
      await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image').click()`)
      for (let i = 0; i < 30 && !await page.evaluate(`document.querySelector('.transcript-lightbox[open]')`); i++) await Bun.sleep(20)
      await page.evaluate(`Promise.all([...document.querySelector('.transcript-lightbox .overlay__surface').getAnimations()].map(animation => animation.finished))`)
      const dialog = await page.evaluate(`(() => { const d = document.querySelector('.transcript-lightbox'); const box = d.querySelector('.overlay__surface').getBoundingClientRect(); return { open: Boolean(d?.open), focused: Boolean(d?.contains(document.activeElement)), contained: box.left >= -1 && box.right <= innerWidth + 1 && box.top >= -1 && box.bottom <= innerHeight + 1, sticky: getComputedStyle(d.querySelector('.overlay__head')).position === 'sticky', reduced: getComputedStyle(d.querySelector('.overlay__surface')).animationName === 'none' } })()`)
      expect(dialog).toEqual({ open: true, focused: true, contained: true, sticky: false, reduced: theme === "dark" })
      await page.pressKey("Tab", "Tab", 9)
      expect(await page.evaluate(`document.querySelector('.transcript-lightbox')?.contains(document.activeElement) ?? false`)).toBe(true)
      await Bun.write(new URL(`../../../.cache/tmp/transcript-images-${theme}-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      await page.evaluate(`document.querySelector('.transcript-lightbox').click()`)
      for (let i = 0; i < 20 && await page.evaluate(`Boolean(document.querySelector('.transcript-lightbox[open]'))`, decodeBoolean); i++) await Bun.sleep(20)
      expect(await page.evaluate(`document.querySelector('.transcript-lightbox[open]') === null`)).toBe(true)
      await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image').click()`)
      for (let i = 0; i < 20 && !await page.evaluate(`Boolean(document.querySelector('.transcript-lightbox[open]'))`); i++) await Bun.sleep(20)
      await page.pressEscape()
      for (let i = 0; i < 20 && await page.evaluate(`document.querySelector('.transcript-lightbox[open]')`); i++) await Bun.sleep(20)
      expect(await page.evaluate(`document.querySelector('.transcript-lightbox[open]') === null`)).toBe(true)
    } finally { await page.close() }
  })

  test("keeps a tall image below the lightbox header and inside the viewport on a phone", async () => {
    const page = await browser!.openPage()
    try {
      for (const [width, height] of [[390, 844], [1440, 900]]) {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?images=1&theme=dark`)
        for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-tool__toggle')`); i++) await Bun.sleep(50)
        await page.evaluate(`document.querySelector('.transcript-tool__toggle').click()`)
        for (let i = 0; i < 40 && !await page.evaluate(`Boolean(document.querySelector('[data-message-id="msg_tool_image"] .transcript-image[aria-label="Open image tall.png"] img')?.complete)`); i++) await Bun.sleep(25)
        await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image[aria-label="Open image tall.png"]').click()`)
        for (let i = 0; i < 30 && !await page.evaluate(`Boolean(document.querySelector('.transcript-lightbox[open] .overlay__body img')?.complete)`); i++) await Bun.sleep(20)
        await page.evaluate(`Promise.all([...document.querySelector('.transcript-lightbox .overlay__surface').getAnimations()].map(animation => animation.finished))`)
        const layout = await page.evaluate(`(() => {
          const d = document.querySelector('.transcript-lightbox')
          const surface = d.querySelector('.overlay__surface').getBoundingClientRect()
          const head = d.querySelector('.overlay__head').getBoundingClientRect()
          const body = d.querySelector('.overlay__body')
          const image = d.querySelector('.overlay__body img').getBoundingClientRect()
          return { headAboveImage: head.bottom <= image.top + 1 && head.top >= surface.top - 1,
            imageInsideSurface: image.top >= surface.top - 1 && image.bottom <= surface.bottom + 1 && image.left >= surface.left - 1 && image.right <= surface.right + 1,
            surfaceInsideViewport: surface.top >= -1 && surface.bottom <= innerHeight + 1 && surface.left >= -1 && surface.right <= innerWidth + 1,
            imageInsideViewport: image.top >= -1 && image.bottom <= innerHeight + 1,
            bodyScrolls: body.scrollHeight > body.clientHeight + 1 }
        })()`)
        expect(layout).toEqual({ headAboveImage: true, imageInsideSurface: true, surfaceInsideViewport: true, imageInsideViewport: true, bodyScrolls: false })
        await Bun.write(new URL(`../../../.cache/tmp/transcript-lightbox-tall-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        await page.pressEscape()
        for (let i = 0; i < 20 && await page.evaluate(`document.querySelector('.transcript-lightbox[open]')`); i++) await Bun.sleep(20)
      }
    } finally { await page.close() }
  })

  test("sizes user image thumbnails within the message column and omits an empty text bubble", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]]) {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?images=1&theme=${theme}`)
        for (let i = 0; i < 60 && !await page.evaluate(`['msg_image', 'msg_image_only'].every((id) => document.querySelector('[data-message-id="' + id + '"] .transcript-image img')?.complete) && Boolean(document.querySelector('[data-message-id="msg_image"] .transcript-image__unavailable'))`); i++) await Bun.sleep(25)
        const layout = await page.evaluate(`(() => {
          const thumbnails = ['msg_image', 'msg_image_only'].map((id) => {
            const message = document.querySelector('[data-message-id="' + id + '"]').getBoundingClientRect()
            const frame = document.querySelector('[data-message-id="' + id + '"] .transcript-attachment .transcript-image').getBoundingClientRect()
            const image = document.querySelector('[data-message-id="' + id + '"] .transcript-image img').getBoundingClientRect()
            const bubble = document.querySelector('[data-message-id="' + id + '"] .transcript-message__bubble').getBoundingClientRect()
            return { width: Math.round(frame.width), ratio: Math.round(frame.width / frame.height * 100) / 100, painted: image.width >= 80 && image.height >= 50, insideBubble: frame.left >= bubble.left - 1 && frame.right <= bubble.right + 1,
              inside: frame.left >= message.left - 1 && frame.right <= message.right + 1 && frame.right <= innerWidth }
          })
          return { thumbnails, unavailableWidth: Math.round(document.querySelector('[data-message-id="msg_image"] .transcript-image__unavailable').getBoundingClientRect().width),
            imageOnlyTexts: document.querySelectorAll('[data-message-id="msg_image_only"] .transcript-message__bubble-text').length,
            imageOnlyBubbles: document.querySelectorAll('[data-message-id="msg_image_only"] .transcript-message__bubble').length,
            textBubbles: document.querySelectorAll('[data-message-id="msg_image"] .transcript-message__bubble').length }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, thumbnails: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, width: (decodeNumber)(record["width"]), ratio: (decodeNumber)(record["ratio"]), painted: (decodeBoolean)(record["painted"]), inside: (decodeBoolean)(record["inside"]), insideBubble: (decodeBoolean)(record["insideBubble"]) } }))(record["thumbnails"]), unavailableWidth: (decodeNumber)(record["unavailableWidth"]), imageOnlyTexts: (decodeNumber)(record["imageOnlyTexts"]), imageOnlyBubbles: (decodeNumber)(record["imageOnlyBubbles"]), textBubbles: (decodeNumber)(record["textBubbles"]) } })
        for (const thumbnail of layout.thumbnails) {
          expect(thumbnail.width).toBe(80)
          expect(thumbnail.ratio).toBeCloseTo(10 / 7, 1)
          expect(thumbnail).toMatchObject({ painted: true, inside: true, insideBubble: true })
        }
        expect(layout.unavailableWidth).toBeGreaterThanOrEqual(160)
        expect({ imageOnlyTexts: layout.imageOnlyTexts, imageOnlyBubbles: layout.imageOnlyBubbles, textBubbles: layout.textBubbles }).toEqual({ imageOnlyTexts: 0, imageOnlyBubbles: 1, textBubbles: 1 })
      }
    } finally { await page.close() }
  })

  test("keeps loaded user and tool images mounted through streaming, reconciliation, older history, and reconnect", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) for (const [width, height] of [[390, 844], [1440, 900]] as const) {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?images=1&theme=${theme}`)
        for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-tool__toggle') !== null`); i++) await Bun.sleep(50)
        await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-tool__toggle').click()`)
        for (let i = 0; i < 60 && !await page.evaluate(`[...document.querySelectorAll('[data-message-id="msg_image"] .transcript-image img, [data-message-id="msg_tool_image"] .transcript-image img')].length === 2 && [...document.querySelectorAll('[data-message-id="msg_image"] .transcript-image img, [data-message-id="msg_tool_image"] .transcript-image img')].every((img) => img.complete && img.naturalWidth > 0)`); i++) await Bun.sleep(50)
        expect(await page.evaluate(`window.imageFetchCount()`)).toBe(1)
        await page.evaluate(`(() => {
          const user = document.querySelector('[data-message-id="msg_image"] .transcript-image img');
          const tool = document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img');
          const userRow = document.querySelector('[data-message-id="msg_image"]');
          const userHeight = userRow.getBoundingClientRect().height;
          const probe = { user, tool, userRow, userContainer: user.closest('.transcript-attachment'), toolRow: tool.closest('[data-message-id]'), userSrc: user.src, toolSrc: tool.src, removed: 0, srcChanges: 0, loading: 0, heights: [userHeight] };
          const resize = new ResizeObserver(() => probe.heights.push(userRow.getBoundingClientRect().height));
          resize.observe(userRow);
          const observer = new MutationObserver((records) => {
            for (const record of records) {
              if (record.type === 'attributes' && record.attributeName === 'src') probe.srcChanges++;
              for (const node of record.removedNodes) if (node === user || node === tool || node instanceof Element && (node.contains(user) || node.contains(tool))) probe.removed++;
              for (const node of record.addedNodes) if (node instanceof Element && (node.matches('.transcript-image__loading') || node.querySelector('.transcript-image__loading'))) probe.loading++;
            }
          });
          observer.observe(document.querySelector('.transcript'), { childList: true, subtree: true, attributes: true, attributeFilter: ['src'] });
          window.imageProbe = () => ({ sameUser: probe.user === document.querySelector('[data-message-id="msg_image"] .transcript-image img'), sameTool: probe.tool === document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img'), sameUserRow: probe.userRow === document.querySelector('[data-message-id="msg_image"]'), sameUserContainer: probe.userContainer === document.querySelector('[data-message-id="msg_image"] .transcript-attachment'), sameToolRow: probe.toolRow === document.querySelector('[data-message-id="msg_tool_image"]'), sameSources: probe.userSrc === document.querySelector('[data-message-id="msg_image"] .transcript-image img')?.src && probe.toolSrc === document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img')?.src, removed: probe.removed, srcChanges: probe.srcChanges, loading: probe.loading, heightChanges: probe.heights.filter((value) => Math.abs(value - userHeight) > 1).length, fetches: window.imageFetchCount() });
        })()`)
        for (let i = 0; i < 10; i++) await page.evaluate(`window.imageUpdate('stream')`)
        for (const operation of ["live", "reconcile", "prepend", "reconnect"]) await page.evaluate(`window.imageUpdate('${operation}')`)
        await Bun.sleep(120)
        expect(await page.evaluate(`window.imageProbe()`)).toEqual({ sameUser: true, sameTool: true, sameUserRow: true, sameUserContainer: true, sameToolRow: true, sameSources: true, removed: 0, srcChanges: 0, loading: 0, heightChanges: 0, fetches: 1 })
      }
    } finally { await page.close() }
  }, 30_000)

  test("recovers a changed tool image source after an invalid image without resetting unchanged images", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?images=1`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-tool__toggle') !== null`); i++) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-tool__toggle').click()`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img')?.naturalWidth > 0`); i++) await Bun.sleep(50)
      await page.evaluate(`window.imageUpdate('corrupt-tool')`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image__unavailable') !== null`); i++) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image__unavailable') !== null`)).toBe(true)
      await page.evaluate(`window.imageUpdate('repair-tool')`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img')?.naturalWidth > 0`); i++) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('[data-message-id="msg_tool_image"] .transcript-image img')?.naturalWidth > 0`)).toBe(true)
    } finally { await page.close() }
  })

  test("offers retry when a managed user image cannot load", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?images=1`)
      for (let i = 0; i < 80 && !await page.evaluate(`document.querySelector('[data-message-id="msg_image"] .transcript-image__unavailable')`); i++) await Bun.sleep(25)
      expect(await page.evaluate(`document.querySelector('[data-message-id="msg_image"] .transcript-image__unavailable')?.textContent ?? ''`)).toContain("Image unavailable")
      await page.evaluate(`document.querySelector('[data-message-id="msg_image"] .transcript-image__unavailable button').click()`)
      for (let i = 0; i < 80 && !await page.evaluate(`document.querySelector('[data-message-id="msg_image"] .transcript-image__unavailable')`); i++) await Bun.sleep(25)
      expect(await page.evaluate(`Boolean(document.querySelector('[data-message-id="msg_image"] .transcript-image__unavailable button'))`)).toBe(true)
    } finally { await page.close() }
  })
  test("renders Project lifecycle descriptions as ordinary notices without Open actions or prompt ticks", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?visibility=1`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_follow_up"]')`); i++) await Bun.sleep(50)
      const state = await page.evaluate(`(() => ({
        ids: [...document.querySelectorAll('.transcript-navigation__item')].map(row => row.dataset.messageId),
        notices: [...document.querySelectorAll('[data-message-id^="msg_project_"] .transcript-message__system')].map(notice => [notice.textContent.trim(), !!notice.closest('li').querySelector('a, button')]),
        cards: [...document.querySelectorAll('.project-event')].map(card => [card.dataset.event, card.querySelector('strong').textContent, card.querySelector('a').textContent.trim()]),
        ticks: [...document.querySelectorAll('.transcript-navigation__tick')].filter(tick => tick.getBoundingClientRect().width > 0).map(tick => tick.getAttribute('aria-label')),
        raw: /TeamView ·|Session state ·|memberSequence/.test(document.body.innerText),
      }))()`)
      expect(state).toEqual({
        ids: ["msg_ordinary", "msg_notification", "msg_project_0", "msg_project_1", "msg_project_2", "msg_project_3", "msg_project_4", "msg_follow_up"],
        notices: [["Project notification", false], ["Project notification", false], ["Project notification", false]],
        cards: [["completed", "Fixture worker", "Open"], ["failed", "Fixture worker", "Open"]],
        ticks: ["Go to prompt: Check the repair", "Go to prompt: Review the result"],
        raw: false,
      })
    } finally { await page.close() }
  }, 30_000)

  test("keeps every labeled destination reachable from the phone Find screens sheet at 44px", async () => {
    const page = await browser!.openPage()
    try {
      await page.setCoarsePointer(true)
      for (const theme of ["light", "dark"] as const) for (const width of [320, 360, 390, 430]) {
        await page.setViewport(width, 844)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&theme=${theme}`)
        await openDestinations(page)
        expect(await page.evaluate(`document.querySelectorAll('.bottom-nav, .bottom-nav__item').length`)).toBe(0)
        expect(await page.evaluate(`document.querySelector('dialog.phone-sheet').matches(':modal') && document.querySelector('.phone__scroll').inert`)).toBe(true)
        const nav = await page.evaluate(`(() => { const surface = document.querySelector('.phone-sheet .overlay__surface').getBoundingClientRect(); const items = [...document.querySelectorAll('.phone-sheet .phone-shortcuts button')]; return { minHeight: Math.min(...items.map(item => item.getBoundingClientRect().height)), names: items.map(item => item.getAttribute('aria-label') ?? item.textContent.trim()), labelsVisible: items.every(item => item.innerText.trim().length > 0), inside: items.every(item => { const box = item.getBoundingClientRect(); return box.width >= 44 && box.left >= surface.left && box.right <= surface.right && box.right <= innerWidth }) } })()`, (value: unknown) => { const record = decodeRecord(value); return { minHeight: decodeNumber(record["minHeight"]), names: decodeArray(decodeString)(record["names"]), labelsVisible: decodeBoolean(record["labelsVisible"]), inside: decodeBoolean(record["inside"]) } })
        expect(nav.minHeight).toBeGreaterThanOrEqual(44)
        expect(nav.names.map((name) => name.replace(", waiting for your decision", ""))).toEqual(["Chat", "Sessions", "Projects", "Workspaces", "Usage", "Settings"])
        expect(nav.labelsVisible).toBe(true)
        expect(nav.inside).toBe(true)
        await page.pressEscape()
      }
    } finally { await page.close() }
  }, 45_000)

  test("opens the phone switcher as a full-width bottom sheet in both themes", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["light", "dark"] as const) {
        for (const [width, height] of [[390, 844], [430, 932]]) {
          await page.setViewport(width!, height!)
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&theme=${theme}`)
          await openDestinations(page)
          const geometry = await page.evaluate(`(() => { const dialog = document.querySelector('dialog.phone-sheet[open]'); const surface = dialog.querySelector('.overlay__surface'); const rect = surface.getBoundingClientRect(); return { left: rect.left, top: rect.top, bottom: rect.bottom, width: rect.width, animation: getComputedStyle(surface).animationName, focused: dialog.contains(document.activeElement) } })()`, (value: unknown) => { const record = decodeRecord(value); return { left: decodeNumber(record.left), top: decodeNumber(record.top), bottom: decodeNumber(record.bottom), width: decodeNumber(record.width), animation: decodeString(record.animation), focused: decodeBoolean(record.focused) } })
          expect(geometry.left).toBeCloseTo(0, 0)
          expect(geometry.top).toBeCloseTo(12, 0)
          expect(await page.evaluate(`getComputedStyle(document.querySelector('.phone-sheet .overlay__surface')).borderTopLeftRadius`)).toBe("27px")
          expect(await page.evaluate(`document.querySelector('.phone-sheet__head').getBoundingClientRect().height`)).toBe(70)
          expect(geometry.bottom).toBeCloseTo(height!, 0)
          expect(geometry.width).toBeCloseTo(width!, 0)
          expect(geometry.animation).toBe("phone-in")
          expect(geometry.focused).toBe(true)
          await page.pressEscape()
          for (let i = 0; i < 40 && await page.evaluate(`document.querySelector('dialog.phone-sheet[open]') !== null`, decodeBoolean); i++) await Bun.sleep(20)
          expect(await page.evaluate(`document.querySelector('dialog.phone-sheet[open]') === null`)).toBe(true)
          await until(page, `document.activeElement === document.querySelector('.phone__heading') && !document.querySelector('.phone__scroll').inert`)
        }
      }
      await page.setReducedMotion(true)
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&theme=dark`)
      await openDestinations(page)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('dialog.phone-sheet .overlay__surface')).animationName`)).toBe("none")
    } finally { await page.close() }
  }, 45_000)

  test("places the Sessions library content cleanly inside the suite shell across phone and desktop widths", async () => {
    const page = await browser!.openPage()
    try {
      for (const width of [390, 1440]) {
        await page.setViewport(width, 900)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&theme=light`)
        if (width === 390) {
          await until(page, `!!document.querySelector('.phone-chat[data-session-id]')`)
          await page.evaluate(`document.querySelector('.phone-library__heading [aria-expanded="false"]').click()`)
          await until(page, `!!document.querySelector('.phone [aria-label="Find a session"]')`)
          const geometry = await page.evaluate(`(() => {
            const box = selector => document.querySelector(selector).getBoundingClientRect()
            const heading = box('.phone__header h1'), title = box('.phone-library__heading'), workspace = box('.phone-library__workspace')
            const input = box('.pd-search'), status = box('.pd-pick'), rows = box('ul[aria-label="Chats"]')
            return { count: document.querySelectorAll('.phone-chat').length, aligned: [input, workspace, status].every(b => Math.abs(b.left - rows.left) <= 1 && Math.abs(b.right - rows.right) <= 1), order: heading.top < title.top && title.top < workspace.top && workspace.top < input.top && input.top < status.top && status.top < rows.top, inset: [rows.left, innerWidth - rows.right], overflow: document.documentElement.scrollWidth > innerWidth }
          })()`, decodeRecord)
          expect(decodeNumber(geometry.count)).toBeGreaterThan(0)
          expect(geometry.aligned).toBe(true)
          expect(geometry.order).toBe(true)
          expect(geometry.inset).toEqual([20, 20])
          expect(geometry.overflow).toBe(false)
          continue
        }
        await until(page, `!!document.querySelector('.sessions-page__toolbar') && !!document.querySelector('.sessions-table__row')`)
        await page.evaluate(OPEN_SESSIONS_MORE)
        const result = await page.evaluate(`(() => { const content = document.querySelector('.sessions-page__content').getBoundingClientRect(); const page = document.querySelector('.sessions-page').getBoundingClientRect(); return { rows: document.querySelectorAll('.sessions-table__row').length, left: content.left, right: content.right, pageLeft: page.left, pageRight: page.right, headTop: document.querySelector('.sessions-page .page-head').getBoundingClientRect().top, headingTop: document.querySelector('.sessions-page__title').getBoundingClientRect().top, toolbarTop: document.querySelector('.sessions-page__content .sessions-page__toolbar').getBoundingClientRect().top, filterTop: document.querySelector('.filter-bar').getBoundingClientRect().top } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, rows: (decodeNumber)(record["rows"]), left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]), pageLeft: (decodeNumber)(record["pageLeft"]), pageRight: (decodeNumber)(record["pageRight"]), headTop: (decodeNumber)(record["headTop"]), headingTop: (decodeNumber)(record["headingTop"]), toolbarTop: (decodeNumber)(record["toolbarTop"]), filterTop: (decodeNumber)(record["filterTop"]) } })
        expect(result.rows).toBeGreaterThan(0)
        expect(Math.abs(result.left - result.pageLeft)).toBeLessThanOrEqual(1)
        expect(Math.abs(result.right - result.pageRight)).toBeLessThanOrEqual(1)
        expect(result.headTop).toBeLessThan(result.headingTop)
        expect(result.headTop).toBeLessThan(result.toolbarTop)
        expect(result.toolbarTop).toBeLessThan(result.filterTop)
      }
    } finally { await page.close() }
  })



  test("centers the Focus Sheet on its reading track with the prompt map on its right edge, the draft on its edges and prose right of the spine", async () => {
    const page = await browser!.openPage()
    try {
      for (const [width, height] of [[1440, 900], [1920, 900], [2000, 950]] as const) {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&theme=light`)
        await page.evaluate(`new Promise((resolve, reject) => { const end = performance.now() + 5000; const frame = () => { if (document.querySelector('.transcript-message__text .transcript-md > p') && document.querySelector('.composer__row')) resolve(true); else if (performance.now() > end) reject(new Error('Conversation prose or composer not mounted')); else requestAnimationFrame(frame); }; frame(); })`)
        const geometry = await page.evaluate(`(() => { const nav = document.querySelector('.transcript-navigation'), sheet = nav.closest('.conversation-pane'), root = nav.closest('.workspace__scroll'), box = sheet.getBoundingClientRect(), transcript = nav.getBoundingClientRect(), parent = root.getBoundingClientRect(); const left = box.left - parent.left, right = parent.left + root.clientWidth - box.right; const gutter = parseFloat(getComputedStyle(root).paddingInlineStart), available = root.clientWidth - 2 * gutter, track = innerWidth >= 1600 ? 1080 : parseFloat(getComputedStyle(document.documentElement).fontSize) * 64; const spine = parseFloat(getComputedStyle(document.querySelector('.transcript-navigation__item')).paddingInlineStart); const edges = selector => { const rect = document.querySelector(selector)?.getBoundingClientRect(); return rect ? [Math.round(rect.left - box.left), Math.round(rect.right - box.right)] : null }; const jump = edges('.conversation-jump-slot'); const prose = document.querySelector('.transcript-message__text .transcript-md > p').getBoundingClientRect(); const rail = nav.querySelector('.transcript-navigation__rail'); return { track: Math.abs(box.width - Math.min(available, track)) <= 1, balanced: Math.abs(left - right) <= 1 && Math.min(left, right) >= gutter - 1, draft: (() => { const card = document.querySelector('.composer__body').getBoundingClientRect(), row = document.querySelector('.composer__row').getBoundingClientRect(); return [Math.round(card.width - Math.min(row.width * 0.91, 850)), Math.abs(card.left + card.right - row.left - row.right) <= 2] })(), jumpCentered: (() => { const slot = document.querySelector('.conversation-jump-slot').getBoundingClientRect(), card = document.querySelector('.composer__body').getBoundingClientRect(); return !!jump && slot.width >= card.width && Math.abs(slot.left + slot.right - card.left - card.right) <= 2 })(), prose: [Math.round(prose.left - transcript.left - spine), Math.abs(prose.right - transcript.right) <= 0.5], railFits: !!rail && Math.abs(transcript.right - box.right) <= 1 && rail.getBoundingClientRect().left >= transcript.right - 0.5 && rail.getBoundingClientRect().right <= parent.left + root.clientWidth + 0.5, overflow: root.scrollWidth > root.clientWidth }; })()`, decodeRecord)
        expect(geometry, `${width}x${height}`).toEqual({ track: true, balanced: true, draft: [0, true], jumpCentered: true, prose: [0, true], railFits: true, overflow: false })
      }
    } finally { await page.close() }
  }, 30_000)

  test("floats the prompt map in the right gutter without taking transcript width, opening unnumbered titled rows over the transcript with an on-screen preview", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?navigation=1`)
      for (let i = 0; i < 40 && await page.evaluate(`document.querySelectorAll('.transcript-navigation__tick').length`, decodeNumber) < 12; i++) await Bun.sleep(50)
      const resting = await page.evaluate(`(() => { const rail = document.querySelector('.transcript-navigation__rail').getBoundingClientRect(); const transcript = document.querySelector('.transcript-navigation').getBoundingClientRect(); const parent = document.querySelector('.transcript-navigation').parentElement; const contentRight = parent.getBoundingClientRect().left + parent.clientLeft + parent.clientWidth - parseFloat(getComputedStyle(parent).paddingRight); return { inGutter: rail.left >= transcript.right - 0.5, fullWidth: Math.abs(transcript.right - contentRight) <= 1, titles: getComputedStyle(document.querySelector('.transcript-navigation__tick-title')).display, width: transcript.width } })()`, decodeRecord)
      expect([resting.inGutter, resting.fullWidth, resting.titles]).toEqual([true, true, "none"])
      await page.evaluate(`document.querySelector('.transcript-navigation__tick').focus()`)
      expect(await page.evaluate(`(() => { const rail = document.querySelector('.transcript-navigation__rail').getBoundingClientRect(); const transcript = document.querySelector('.transcript-navigation').getBoundingClientRect(); return rail.left < transcript.right && transcript.width === ${Number(resting.width)} && getComputedStyle(document.querySelector('.transcript-navigation__tick-title')).display !== 'none' })()`)).toBe(true)
      const geometry = await page.evaluate(`(() => { const rail = document.querySelector('.transcript-navigation__rail').getBoundingClientRect(); const tick = document.querySelector('.transcript-navigation__tick').getBoundingClientRect(); const transcript = document.querySelector('.transcript-navigation').getBoundingClientRect(); const preview = document.querySelector('.transcript-navigation__tooltip').getBoundingClientRect(); return { railLeft: rail.left, railWidth: rail.width, tickWidth: tick.width, transcriptRight: transcript.right, previewRight: preview.right, viewport: innerWidth } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, railLeft: (decodeNumber)(record["railLeft"]), railWidth: (decodeNumber)(record["railWidth"]), tickWidth: (decodeNumber)(record["tickWidth"]), transcriptRight: (decodeNumber)(record["transcriptRight"]), previewRight: (decodeNumber)(record["previewRight"]), viewport: (decodeNumber)(record["viewport"]) } })
      expect(geometry.railLeft).toBeLessThan(geometry.transcriptRight)
      expect(geometry.railLeft + geometry.railWidth).toBeLessThanOrEqual(geometry.viewport)
      expect(geometry.tickWidth).toBe(await page.evaluate(`document.querySelector('.transcript-navigation__ticks').getBoundingClientRect().width`, decodeNumber))
      expect(geometry.railWidth - geometry.tickWidth).toBe(10)
      expect(geometry.previewRight).toBeLessThanOrEqual(geometry.viewport)
      expect(await page.evaluate(`[...document.querySelectorAll('.transcript-navigation__tick')].every(tick => tick.querySelector('.transcript-navigation__tick-mark')?.textContent === '' && (tick.querySelector('.transcript-navigation__tick-title')?.textContent ?? '').length > 0)`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.transcript-navigation__controls [aria-label="Jump to top"]') !== null && document.querySelector('.transcript-navigation__rail [aria-label^="Jump to"]') === null`)).toBe(true)
      await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -200 })); root.scrollTop = 0 })()`)
      for (let i = 0; i < 20 && !await page.evaluate(`document.querySelector('.transcript-navigation__controls [aria-label="Jump to latest"]')`); i++) await Bun.sleep(20)
      expect(await page.evaluate(`document.querySelector('.transcript-navigation__controls [aria-label="Jump to latest"]') !== null`)).toBe(true)
    } finally { await page.close() }
  })

  test("keeps user prompt bubbles on the right on phone and tablet", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?navigation=1`)
      for (const [width, height] of [[390, 844], [820, 1180]]) {
        await page.setViewport(width!, height!)
        await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop = 0`)
        const geometry = await page.evaluate(`(() => ({ bubbleRights: [...document.querySelectorAll('.transcript-message--user')].map(row => row.getBoundingClientRect().right), columnRight: document.querySelector('.transcript-navigation').getBoundingClientRect().right }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, bubbleRights: (decodeArray(decodeNumber))(record["bubbleRights"]), columnRight: (decodeNumber)(record["columnRight"]) } })
        expect(geometry.bubbleRights.length).toBeGreaterThan(0)
        expect(geometry.bubbleRights.every((right) => Math.abs(right - geometry.columnRight) <= 1)).toBe(true)
      }
    } finally { await page.close() }
  })

  test("right-aligns user bubbles in the real Conversation shell on phone and tablet", async () => {
    const page = await browser!.openPage()
    try {
      for (const [width, height] of [[390, 844], [820, 1180]]) {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&theme=light`)
        const scroll = width === 390 ? ".phone__scroll" : ".workspace__scroll"
        const row = width === 390 ? ".phone-prompt__bubble" : ".transcript-message--user"
        const column = width === 390 ? ".phone-transcript" : ".transcript-navigation"
        await until(page, `!!document.querySelector('${column} [data-message-id]')`)
        await page.evaluate(`(() => { const root = document.querySelector('${scroll}'); root.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -300 })); root.scrollTop = 0 })()`)
        await until(page, `!!document.querySelector('${row}')`)
        if (width === 390) expect(await page.evaluate(`Math.round(document.querySelector('${row}').getBoundingClientRect().left)`)).toBe(48)
        const geometry = await page.evaluate(`(() => ({ bubbleRight: document.querySelector('${row}').getBoundingClientRect().right, columnRight: document.querySelector('${column}').getBoundingClientRect().right }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, bubbleRight: (decodeNumber)(record["bubbleRight"]), columnRight: (decodeNumber)(record["columnRight"]) } })
        expect(Math.abs(geometry.bubbleRight - geometry.columnRight)).toBeLessThanOrEqual(1)
      }
    } finally { await page.close() }
  })

  test("right-aligns a newly admitted pending prompt while execution is active", async () => {
    const page = await browser!.openPage()
    try {
      for (const [width, height] of [[390, 844], [820, 1180]]) {
        await page.setViewport(width!, height!)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&theme=light`)
        const submit = width === 390 ? '.phone-compose__row [aria-label="Send"]' : '.mini-composer__send'
        const receipt = width === 390 ? '.phone-prompt__bubble [role="status"][aria-label="Sent"]' : '.transcript-message__receipt[aria-label="Sent"]'
        const row = width === 390 ? '.phone-prompt__bubble' : '.transcript-message--user'
        const column = width === 390 ? '.phone-transcript' : '.transcript-navigation'
        const prompt = "Inspect the running Session and keep this prompt pending while I review the transcript."
        await until(page, `!!document.querySelector('.composer__input:enabled')`)
        await page.evaluate(`(() => { const input = document.querySelector('.composer__input'); input.value = ${JSON.stringify(prompt)}; input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
        await until(page, `!!document.querySelector('${submit}:enabled')`)
        await page.evaluate(`document.querySelector('${submit}').click()`)
        const sent = `Array.from(document.querySelectorAll('${receipt}')).map(node => node.closest('${row}')).filter(node => node?.textContent.includes(${JSON.stringify(prompt)}))`
        await until(page, `${sent}.length === 1`)
        const geometry = await page.evaluate(`(() => { const row = ${sent}[0]; return { processing: ${sent}.length, right: row?.getBoundingClientRect().right ?? 0, columnRight: document.querySelector('${column}').getBoundingClientRect().right } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, processing: (decodeNumber)(record["processing"]), right: (decodeNumber)(record["right"]), columnRight: (decodeNumber)(record["columnRight"]) } })
        expect(geometry.processing).toBeGreaterThan(0)
        expect(Math.abs(geometry.right - geometry.columnRight)).toBeLessThanOrEqual(1)
        await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); if (fixture) { fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden' } const root = document.querySelector('${width === 390 ? ".phone__scroll" : ".workspace__scroll"}'); root.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -200 })); root.scrollTop = 0 })()`)
        await Bun.sleep(60)
        await page.evaluate(`${sent}[0]?.scrollIntoView({ block: 'center' })`)
        await Bun.sleep(120)
        await Bun.write(new URL(`../../../.cache/tmp/pending-prompt-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      }
    } finally { await page.close() }
  }, 30_000)


  test("offers top and bottom navigation without covering the todo panel or composer", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?navigation=1`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-navigation')`); i++) await Bun.sleep(50)
      const visibility = () => page.evaluate(`(() => { const top = document.querySelector('.transcript-navigation__controls [aria-label="Jump to top"]'); const bottom = document.querySelector('.transcript-navigation__controls [aria-label="Jump to latest"]'); const controls = document.querySelector('.transcript-navigation__controls')?.getBoundingClientRect(); const slot = document.querySelector('.conversation-jump-slot')?.getBoundingClientRect(); const root = document.querySelector('.workspace__scroll')?.getBoundingClientRect(); const todo = document.querySelector('.todo-panel__inner')?.getBoundingClientRect(); const composer = document.querySelector('.composer')?.getBoundingClientRect(); return { top: Boolean(top && getComputedStyle(top).visibility === 'visible'), bottom: Boolean(bottom && getComputedStyle(bottom).visibility === 'visible'), clear: Boolean(controls && slot && root && todo && composer && slot.height === 0 && Math.abs(root.bottom - todo.top) <= 1 && controls.top >= root.top && controls.bottom <= root.bottom && controls.bottom <= todo.top - 6 && controls.bottom <= composer.top - 6) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeBoolean)(record["top"]), bottom: (decodeBoolean)(record["bottom"]), clear: (decodeBoolean)(record["clear"]) } })
      expect(await visibility()).toEqual({ top: true, bottom: false, clear: true })
      await page.evaluate(`const root = document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -200 })); root.scrollTop = root.scrollHeight / 2`)
      for (let i = 0; i < 20 && !(await visibility()).bottom; i++) await Bun.sleep(20)
      expect(await visibility()).toEqual({ top: true, bottom: true, clear: true })
      await page.evaluate(`document.querySelector('.transcript-navigation__controls [aria-label="Jump to top"]').click()`)
      for (let i = 0; i < 80 && await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`, decodeNumber) > 8; i++) await Bun.sleep(20)
      for (let i = 0; i < 20 && (await visibility()).top; i++) await Bun.sleep(20)
      expect(await visibility()).toEqual({ top: false, bottom: true, clear: true })
      await page.evaluate(`document.querySelector('.transcript-navigation__controls [aria-label="Jump to latest"]').click()`)
      for (let i = 0; i < 80 && await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); return root.scrollHeight - root.clientHeight - root.scrollTop })()`, decodeNumber) > 2; i++) await Bun.sleep(20)
      expect(await visibility()).toEqual({ top: true, bottom: false, clear: true })
    } finally { await page.close() }
  })

  test("keeps the jump control above the full phone composer mount and run row", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(390, 844)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&transcriptProbe=1&theme=light`)
      await until(page, `!!document.querySelector('.phone-compose__row') && !!document.querySelector('[data-message-id="probe_tail"]')`)
      await page.evaluate(`(() => { document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); const fixture = document.querySelector('.fixture'); fixture.style.height = '100dvh'; fixture.style.minHeight = '0'; fixture.style.overflow = 'hidden' })()`)
      await until(page, `document.querySelector('.phone__scroll').scrollHeight > 1500`)
      await page.evaluate(`(() => { const root = document.querySelector('.phone__scroll'); root.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -200 })); root.scrollTop = 300 })()`)
      await until(page, `!!document.querySelector('.phone-latest [aria-label="Jump to latest"]')`)
      expect(await page.evaluate(`document.querySelector('.phone-latest [aria-label="Jump to latest"]').getBoundingClientRect().height >= 44`)).toBe(true)
      await page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))))`)
      const geometry = await page.evaluate(`(() => { const controls = document.querySelector('.phone-latest [aria-label="Jump to latest"]').getBoundingClientRect(); const mount = document.querySelector('.mini-composer__mount').getBoundingClientRect(); const selector = document.querySelector('.phone-compose__row').getBoundingClientRect(); const todo = document.querySelector('.phone-compose__run')?.getBoundingClientRect(); return { controlBottom: controls.bottom, mountTop: mount.top, selectorTop: selector.top, selectorBottom: selector.bottom, todoTop: todo?.top } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, controlBottom: (decodeNumber)(record["controlBottom"]), mountTop: (decodeNumber)(record["mountTop"]), selectorTop: (decodeNumber)(record["selectorTop"]), selectorBottom: (decodeNumber)(record["selectorBottom"]), ...("todoTop" in record ? { todoTop: (decodeOptional(decodeNumber))(record["todoTop"]) } : {}) } })
      expect(geometry.controlBottom).toBeLessThanOrEqual(geometry.mountTop - 6)
      expect(geometry.controlBottom).toBeLessThanOrEqual(geometry.selectorTop - 6)
      if (geometry.todoTop !== undefined) expect(geometry.controlBottom).toBeLessThanOrEqual(geometry.todoTop - 6)
      await page.evaluate(`document.querySelector('.phone-latest [aria-label="Jump to latest"]').click()`)
      await until(page, `(() => { const root = document.querySelector('.phone__scroll'); return root.scrollHeight - root.clientHeight - root.scrollTop <= 2 && !document.querySelector('.phone-latest [aria-label="Jump to latest"]') })()`)
      const top = `document.querySelector('.phone-latest [aria-label="Jump to top"]')`
      expect(await page.evaluate(`!!${top} && ${top}.getBoundingClientRect().height >= 44`)).toBe(true)
      await page.evaluate(`${top}.click()`)
      await until(page, `document.querySelector('.phone__scroll').scrollTop <= 1 && !${top} && !!document.querySelector('.phone-latest [aria-label="Jump to latest"]')`)
      expect(await page.evaluate(`document.querySelector('.composer__input')?.value`)).toBe("")
    } finally { await page.close() }
  })



  for (const [width, height, theme] of [[390, 844, "light"], [375, 812, "dark"], [320, 568, "light"]] as const) {
    test(`Jump to latest reaches the last row from the very top while the phone controls change at ${width}px`, async () => {
      const page = await browser!.openPage()
      try {
        await page.setViewport(width, height)
        await page.setReducedMotion(width !== 390)
        const open = async (probe: "responseProbe" | "transcriptProbe") => {
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&sessionView=focus&${probe}=1&theme=${theme}`)
          await until(page, `!!document.querySelector('.phone-compose__row') && !!document.querySelector('.phone-latest') && window.remoteOperationReport?.().operations['session.snapshot'] > 0`)
          await page.evaluate(`(() => {
            document.querySelector('.fixture__banner')?.remove()
            document.querySelector('.fixture__controls')?.remove()
            Object.assign(document.querySelector('.fixture').style, { height:'100dvh', minHeight:'0', overflow:'hidden' })
          })()`)
          await idle(page)
        }
        const top = '.phone-latest [aria-label="Jump to top"]'
        const latest = '.phone-latest [aria-label="Jump to latest"]'
        const press = async (selector: string) => {
          const button = await point(page, element(selector))
          expect(button.width).toBeGreaterThanOrEqual(44)
          expect(button.height).toBeGreaterThanOrEqual(44)
          await page.mouse("mouseMoved", button.x, button.y)
          await page.mouse("mousePressed", button.x, button.y)
          await page.mouse("mouseReleased", button.x, button.y)
        }
        const position = `(() => {
          const rect = selector => document.querySelector(selector).getBoundingClientRect()
          const root = document.querySelector('.phone__scroll'), mount = rect('.mini-composer__mount'), slot = rect('.phone-jump-slot')
          const controls = [...document.querySelectorAll('.phone-latest > button')].map(button => button.getBoundingClientRect())
          return { top:root.scrollTop, remaining:root.scrollHeight - root.clientHeight - root.scrollTop, slot:slot.height,
            targets:controls.length, clear:controls.every(button => button.top >= root.getBoundingClientRect().bottom &&
              mount.top - button.bottom === 8 && rect('.phone-compose__run').top - button.bottom === 8),
            tail:!!document.querySelector('[data-message-id="probe_tail"]'), draft:document.querySelector('.composer__input').value,
            latest:!!document.querySelector('${latest}'), overflow:document.documentElement.scrollWidth-innerWidth }
        })()`
        await open("responseProbe")
        expect(await page.evaluate(position, decodeRecord)).toMatchObject({ targets: 0, slot: 0, overflow: 0 })
        await open("transcriptProbe")
        await until(page, `!!${element(top)} && !!document.querySelector('[data-message-id="probe_tail"]')`)
        await idle(page)
        expect(await page.evaluate(position, decodeRecord)).toMatchObject({ targets: 1, slot: 52, clear: true, latest: false, remaining: 0 })
        await page.wheel(175, 243, 0, -580)
        await until(page, `!!${element(latest)} && !!${element(top)}`)
        await idle(page)
        expect(await page.evaluate(position, decodeRecord)).toMatchObject({ targets: 2, slot: 52, clear: true, latest: true })
        await press(top)
        await until(page, `document.querySelector('.phone__scroll').scrollTop <= 1 && !${element(top)} && !!${element(latest)}`)
        await idle(page)
        expect(await page.evaluate(position, decodeRecord)).toMatchObject({ top: 0, targets: 1, slot: 52, clear: true, latest: true, tail: false })
        await press(latest)
        await until(page, `!!${element(top)} && !${element(latest)} && !!document.querySelector('[data-message-id="probe_tail"]')`)
        await idle(page)
        const frames = await page.evaluate(`(async () => {
          const frames = []
          for (let i = 0; i < 5; i++) {
            await new Promise(resolve => requestAnimationFrame(resolve))
            frames.push(${position})
          }
          return frames
        })()`, decodeArray(decodeRecord))
        expect(frames).toHaveLength(5)
        for (const frame of frames) {
          expect(frame).toMatchObject({ targets: 1, slot: 52, clear: true, latest: false, tail: true, draft: "", overflow: 0 })
          expect(Math.abs(decodeNumber(frame.remaining))).toBeLessThanOrEqual(1)
        }
        expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
      } finally { await page.close() }
    }, 30_000)
  }

  test("shows subagent notification status and excerpt without raw JSON or a user bubble", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?notification=1`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_notification"]')`); i++) await Bun.sleep(50)
      const summary = await page.evaluate(`(() => ({ text: document.querySelector('[data-message-id="msg_notification"]')?.textContent ?? '', bubbles: document.querySelectorAll('.transcript-message--user .transcript-message__bubble').length, raw: document.body.innerText.includes('{"source":"subagent_notification"') }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), bubbles: (decodeNumber)(record["bubbles"]), raw: (decodeBoolean)(record["raw"]) } })
      expect(summary.text).toContain("ses_child")
      expect(summary.text).toContain("completed")
      expect(summary.raw).toBe(false)
      expect(summary.bubbles).toBe(1)
      const toggle = `document.querySelector('[data-message-id="msg_notification"] button[aria-expanded="false"][aria-controls]')`
      expect(await page.evaluate(`!!${toggle}?.querySelector('svg')`, decodeBoolean)).toBe(true)
      await page.evaluate(`${toggle}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(`document.querySelector('[data-message-id="msg_notification"]')?.textContent ?? ''`)).toContain("Tests pass and the repair is verified.")
      if (process.env.YCODING_WEB_CAPTURE_DIR) await Bun.write(`${process.env.YCODING_WEB_CAPTURE_DIR}/transcript-notification-light-390x844.png`, Buffer.from(await page.screenshot(), "base64"))
    } finally { await page.close() }
  })

  test("mounts navigation in the real Conversation shell scroll column", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?theme=light`)
      for (let i = 0; i < 80 && !await page.evaluate(`document.querySelector('.app--conversation.app--selected .transcript-navigation')`); i++) await Bun.sleep(50)
      await Bun.sleep(250)
      const result = await page.evaluate(`(() => { const nav = document.querySelector('.app--conversation.app--selected .transcript-navigation'); const root = nav?.closest('.workspace__scroll'); const main = nav?.closest('.workspace__main'); const slot = main?.querySelector('.conversation-jump-slot'); return { scroll: Boolean(root), railControls: Boolean(nav?.querySelector('.transcript-navigation__rail [aria-label^="Jump to"]')), controlsInSlot: Boolean(slot?.querySelector('.transcript-navigation__controls')), slotHeight: slot?.getBoundingClientRect().height, slotAligned: (() => { const edge = slot?.getBoundingClientRect(), card = document.querySelector('.composer__body').getBoundingClientRect(); return !!edge && edge.width >= card.width && Math.abs(edge.left + edge.right - card.left - card.right) <= 2 })(), overflow: document.documentElement.scrollWidth > innerWidth } })()`)
      expect(result).toEqual({ scroll: true, railControls: false, controlsInSlot: true, slotHeight: 0, slotAligned: true, overflow: false })
    } finally { await page.close() }
  })

  test("shows one activity indicator on the active row and none on the assistant header", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?running=1`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-tool')`); i++) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelectorAll('.transcript-tool .transcript-dot-trail').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelectorAll('.transcript-message__agent .transcript-dot-trail').length`)).toBe(0)
    } finally { await page.close() }
  })

  test("animates a tool disclosure closed without losing its accessible state", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-tool__toggle')`); i++) await Bun.sleep(50)
      const states = await page.evaluate(`(async () => {
        const toggle = document.querySelector('.transcript-tool__toggle');
        const panel = document.querySelector('.transcript-tool__body');
        const id = toggle.getAttribute('aria-controls');
        const label = toggle.textContent;
        const state = () => ({
          expanded: toggle.getAttribute('aria-expanded'),
          inert: panel.inert,
          ariaHidden: panel.getAttribute('aria-hidden'),
          height: panel.getBoundingClientRect().height,
        });
        toggle.focus({ preventScroll: true });
        toggle.click();
        await Promise.all(panel.getAnimations().map(animation => animation.finished));
        const opened = state();
        toggle.click();
        const closing = state();
        const animations = panel.getAnimations();
        const transitions = animations.map(animation => animation.transitionProperty).sort();
        await Promise.all(animations.map(animation => animation.finished));
        return {
          opened: { ...opened, height: opened.height > 0 },
          closing: { ...closing, height: closing.height > 0 },
          transitions,
          closed: state(),
          controlRetained: document.querySelector('.transcript-tool__toggle') === toggle &&
            document.activeElement === toggle && !toggle.disabled && label.trim() !== '' && toggle.textContent === label,
          relationshipRetained: Boolean(id) && toggle.getAttribute('aria-controls') === id && document.getElementById(id) === panel,
        };
      })()`)
      expect(states).toEqual({
        opened: { expanded: "true", inert: false, ariaHidden: null, height: true },
        closing: { expanded: "false", inert: true, ariaHidden: "true", height: true },
        transitions: ["grid-template-rows", "opacity"],
        closed: { expanded: "false", inert: true, ariaHidden: "true", height: 0 },
        controlRetained: true,
        relationshipRetained: true,
      })
    } finally { await page.close() }
  })

  test("follows a streaming tail until the reader scrolls away, then offers jump and prompt ticks", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?navigation=1`)
      expect(await page.evaluate(`document.querySelector('.transcript-navigation') !== null`)).toBe(true)
      const atEnd = () => page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); return root.scrollHeight - root.clientHeight - root.scrollTop })()`, decodeNumber)
      const controls = () => page.evaluate(`(() => ({ top: Boolean(document.querySelector('.transcript-navigation__controls [aria-label="Jump to top"]')), bottom: Boolean(document.querySelector('.transcript-navigation__controls [aria-label="Jump to latest"]')) }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, top: (decodeBoolean)(record["top"]), bottom: (decodeBoolean)(record["bottom"]) } })
      expect(await atEnd()).toBeLessThanOrEqual(2)
      expect(await controls()).toEqual({ top: true, bottom: false })
      await page.evaluate(`document.querySelector('#append').click()`)
      for (let i = 0; i < 10 && await atEnd() > 2; i++) await Bun.sleep(20)
      expect(await atEnd()).toBeLessThanOrEqual(2)
      await page.evaluate(`document.querySelector('.workspace__scroll').dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -200 })); document.querySelector('.workspace__scroll').scrollTop = 0`)
      expect(await atEnd()).toBeGreaterThan(48)
      for (let i = 0; i < 100; i++) {
        const state = await controls()
        if (!state.top && state.bottom) break
        await Bun.sleep(20)
      }
      expect(await controls()).toEqual({ top: false, bottom: true })
      await page.evaluate(`document.querySelector('#append').click()`)
      expect(await atEnd()).toBeGreaterThan(48)
      await page.evaluate(`document.querySelector('.transcript-navigation__controls [aria-label="Jump to latest"]').click()`)
      for (let i = 0; i < 80 && await atEnd() > 2; i++) await Bun.sleep(20)
      expect(await atEnd()).toBeLessThanOrEqual(2)
      for (let i = 0; i < 20 && (await controls()).bottom; i++) await Bun.sleep(20)
      expect(await controls()).toEqual({ top: true, bottom: false })
      await page.evaluate(`document.querySelector('#append').click()`)
      for (let i = 0; i < 10 && await atEnd() > 2; i++) await Bun.sleep(20)
      expect(await atEnd()).toBeLessThanOrEqual(2)
      await page.setViewport(1440, 900)
      await Bun.sleep(300)
      expect(await page.evaluate(`document.querySelectorAll('.transcript-navigation__tick').length`)).toBe(12)
      await page.evaluate(`document.querySelector('.transcript-navigation__tick').focus()`)
      expect(await page.evaluate(`document.querySelector('.transcript-navigation__tooltip')?.textContent ?? ''`)).toContain("Prompt 1")
      await page.evaluate(`document.querySelector('.transcript-navigation__tick').click()`)
      expect(await page.evaluate(`document.activeElement?.dataset.messageId === 'prompt_0'`)).toBe(true)
      for (let i = 0; i < 30 && await atEnd() <= 48; i++) await Bun.sleep(20)
      expect(await atEnd()).toBeGreaterThan(48)
    } finally { await page.close() }
  })

  test("keeps a followed tail after retention pruning and starts a newly opened transcript at the end", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?navigation=1`)
      for (let i = 0; i < 40 && await page.evaluate(`document.querySelectorAll('.transcript-navigation__tick').length`, decodeNumber) < 12; i++) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('#prune').click()`)
      for (let i = 0; i < 20 && await page.evaluate(`document.querySelectorAll('.transcript-navigation__tick').length`) !== 6; i++) await Bun.sleep(20)
      expect(await page.evaluate(`document.querySelectorAll('.transcript-navigation__tick').length`)).toBe(6)
      expect(await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); return root.scrollHeight - root.clientHeight - root.scrollTop })()`)).toBeLessThanOrEqual(2)
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?navigation=1`)
      for (let i = 0; i < 40 && await page.evaluate(`document.querySelectorAll('.transcript-navigation__tick').length`, decodeNumber) < 12; i++) await Bun.sleep(50)
      expect(await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); return root.scrollHeight - root.clientHeight - root.scrollTop })()`)).toBeLessThanOrEqual(2)
    } finally { await page.close() }
  })

  test("large synthetic transcripts mount a bounded window and stay complete across a compaction", async () => {
    if (!browser) throw new Error("Browser not started")
    const counts: { readonly messages: number; readonly nodes: number; readonly reasoningBodies: number; readonly first: boolean; readonly height: number }[] = []
    for (const synthetic of ["full", "compacted"]) {
      const page = await browser.openPage()
      try {
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?synthetic=${synthetic}`)
        for (let i = 0; i < 80 && await page.evaluate(`document.querySelectorAll('.transcript-message').length`) === 0; i++) await Bun.sleep(50)
        for (let i = 0; i < 80 && !await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); return root.scrollHeight - root.clientHeight - root.scrollTop <= 2 })()`); i++) await Bun.sleep(50)
        const mounted = await page.evaluate(`({ messages: document.querySelectorAll('.transcript-message').length, nodes: document.querySelectorAll('*').length, reasoningBodies: document.querySelectorAll('.transcript-reasoning__content').length, height: document.querySelector('.transcript').getBoundingClientRect().height })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, messages: (decodeNumber)(record["messages"]), nodes: (decodeNumber)(record["nodes"]), reasoningBodies: (decodeNumber)(record["reasoningBodies"]), height: (decodeNumber)(record["height"]) } })
        await page.evaluate(`(() => { const root = document.querySelector('.workspace__scroll'); root.dispatchEvent(new WheelEvent('wheel', { bubbles: true, deltaY: -300 })); root.scrollTop = 0 })()`)
        for (let i = 0; i < 80 && !await page.evaluate(`document.querySelector('[data-message-id="msg_0"]') !== null`); i++) await Bun.sleep(25)
        counts.push({ ...mounted, first: await page.evaluate(`document.querySelector('[data-message-id="msg_0"]') !== null`, decodeBoolean) })
      } finally { await page.close() }
    }
    for (const count of counts) {
      expect(count.messages).toBeGreaterThan(0)
      expect(count.messages).toBeLessThanOrEqual(60)
      expect(count.nodes).toBeLessThan(6_000)
    }
    expect(counts[1]!.height).toBe(counts[0]!.height)
    expect(counts.map((count) => count.first)).toEqual([true, true])
    console.log(`Synthetic transcript DOM: full ${counts[0]!.nodes} nodes, compacted ${counts[1]!.nodes} nodes`)
    expect(counts.map((count) => count.reasoningBodies)).toEqual([0, 0])
  })
  test("groups safe reasoning and preserves keyboard disclosure and streamed identity", async () => {
    if (!browser) throw new Error("Browser not started")
    const page = await browser.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-reasoning') !== null`); i++) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelectorAll('.transcript-reasoning').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelector('.transcript-reasoning__toggle').textContent`)).toContain("Thought · 2s")
      expect(await page.evaluate(`document.querySelectorAll('.transcript-reasoning__content').length`)).toBe(0)
      await page.evaluate(`document.querySelector('.transcript-reasoning__toggle').focus()`)
      expect(await page.evaluate(`document.activeElement === document.querySelector('.transcript-reasoning__toggle')`)).toBe(true)
      await page.pressKey(" ", "Space", 32)
      expect(await page.evaluate(`document.querySelector('.transcript-reasoning__toggle').getAttribute('aria-expanded') === 'true' && document.querySelector('.transcript-reasoning').hasAttribute('data-open')`)).toBe(true)
      for (let i = 0; i < 20 && !await page.evaluate(`document.querySelector('.transcript-reasoning strong') !== null`); i++) await Bun.sleep(20)
      const result = await page.evaluate(`({ bold: document.querySelector('.transcript-reasoning strong')?.textContent ?? '', code: document.querySelector('.transcript-reasoning code')?.textContent ?? '', literal: document.querySelector('.transcript-reasoning').textContent.includes('**'), unsafe: document.querySelectorAll('.transcript-reasoning img').length, answer: document.querySelector('.transcript-message--assistant .transcript-message__text')?.textContent ?? '' })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, bold: (decodeString)(record["bold"]), code: (decodeString)(record["code"]), literal: (decodeBoolean)(record["literal"]), unsafe: (decodeNumber)(record["unsafe"]), answer: (decodeString)(record["answer"]) } })
      expect(result).toMatchObject({ bold: "Important", code: "code", literal: false, unsafe: 0 })
      expect(result.answer).toContain("Final answer")
      await page.evaluate(`document.querySelector('.transcript-reasoning').dataset.identity = 'retained'; document.querySelector('#stream').click()`)
      expect(await page.evaluate(`({ open: document.querySelector('.transcript-reasoning__toggle').getAttribute('aria-expanded') === 'true', retained: document.querySelector('.transcript-reasoning').dataset.identity === 'retained', streamed: document.querySelector('.transcript-reasoning__body')?.textContent.includes('Streamed detail') ?? false })`)).toEqual({ open: true, retained: true, streamed: true })
      await page.pressKey(" ", "Space", 32)
      expect(await page.evaluate(`(() => { const body = document.querySelector('.transcript-reasoning__body'); return document.querySelector('.transcript-reasoning__toggle').getAttribute('aria-expanded') === 'false' && !document.querySelector('.transcript-reasoning').hasAttribute('data-open') && body.inert && body.getAttribute('aria-hidden') === 'true' })()`)).toBe(true)
    } finally { await page.close() }
  })

  test("assistant prose fills the column and a pending prompt keeps a static receipt while the session runs", async () => {
    const page = await browser!.openPage()
    try {
      for (const [width, height] of [[390, 844], [1440, 900], [2000, 950]] as const) {
        await page.setViewport(width, height)
        await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?status=running`)
        for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-message--assistant .transcript-md p')`); i++) await Bun.sleep(50)
        await page.evaluate(`document.fonts.ready`)
        expect(await page.evaluate(`(() => {
          const assistant = document.querySelector('.transcript-message--assistant')
          const tool = assistant.querySelector('.transcript-tool-group, .transcript-tool').getBoundingClientRect()
          const prose = assistant.querySelector('.transcript-message__text .transcript-md').getBoundingClientRect()
          const scroll = assistant.closest('.workspace__scroll')
          return { left: Math.round(prose.left - tool.left), right: Math.round(prose.right - tool.right), overflow: scroll.scrollWidth > scroll.clientWidth }
        })()`, decodeRecord)).toEqual({ left: 0, right: 0, overflow: false })
        const geometry = await page.evaluate(`(() => { const md = document.querySelector('.transcript-message--assistant .transcript-md').getBoundingClientRect(); const receipt = document.querySelector('.transcript-message--user .transcript-message__receipt'); return { paragraph: document.querySelector('.transcript-message--assistant .transcript-md p').getBoundingClientRect().width, list: document.querySelector('.transcript-message--assistant .transcript-md ul').getBoundingClientRect().width, quote: document.querySelector('.transcript-message--assistant .transcript-md blockquote').getBoundingClientRect().width, heading: document.querySelector('.transcript-message--assistant .transcript-md__heading').getBoundingClientRect().width, column: md.width, user: document.querySelector('.transcript-message--user').getBoundingClientRect().width, userRule: getComputedStyle(document.querySelector('.transcript-message--user .transcript-message__bubble')).borderInlineStartWidth === getComputedStyle(document.documentElement).getPropertyValue('--yc-border-width').trim(), userMeasure: document.querySelector('.transcript-message--user .transcript-message__bubble-text').getBoundingClientRect().width, receipt: receipt?.getAttribute('aria-label') ?? '', role: receipt?.getAttribute('role') ?? '', animation: receipt ? getComputedStyle(receipt).animationName : '' } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, paragraph: (decodeNumber)(record["paragraph"]), list: (decodeNumber)(record["list"]), quote: (decodeNumber)(record["quote"]), heading: (decodeNumber)(record["heading"]), column: (decodeNumber)(record["column"]), user: (decodeNumber)(record["user"]), userRule: (decodeBoolean)(record["userRule"]), userMeasure: (decodeNumber)(record["userMeasure"]), receipt: (decodeString)(record["receipt"]), role: (decodeString)(record["role"]), animation: (decodeString)(record["animation"]) } })
        expect(Math.abs(geometry.paragraph - geometry.column)).toBeLessThanOrEqual(1)
        expect(Math.abs(geometry.list - geometry.column)).toBeLessThanOrEqual(1)
        expect(Math.abs(geometry.quote - geometry.column)).toBeLessThanOrEqual(1)
        expect(Math.abs(geometry.heading - geometry.column)).toBeLessThanOrEqual(1)
        expect(geometry.userRule).toBe(true)
        expect(geometry.userMeasure).toBeLessThanOrEqual(geometry.column)
        expect(geometry.receipt).toBe("Sent")
        expect(geometry.role).toBe("status")
        expect(geometry.animation).toBe("none")
      }
      await page.setReducedMotion(true)
      await page.evaluate(`document.querySelector('#admit').click()`)
      expect(await page.evaluate(`document.querySelector('.transcript-message__receipt')?.getAttribute('aria-label') ?? ''`)).toBe("Sent")
      expect(await page.evaluate(`document.querySelector('.transcript-message__receipt .delivery-status')?.dataset.state ?? ''`)).toBe("processing")
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.transcript-message__receipt')).animationName`)).toBe("none")
      await page.evaluate(`document.querySelector('#consume').click()`)
      expect(await page.evaluate(`document.querySelector('.transcript-message__receipt')?.getAttribute('aria-label') ?? ''`)).toBe("Read by YCoding")
    } finally { await page.close() }
  })

  test("sets the prompt and the YCoding reply on one reading column right of the spine with actual read state", async () => {
    if (!browser) throw new Error("Browser not started")
    const page = await browser.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-message--user') !== null`); i++) await Bun.sleep(50)
      const inspect = () => page.evaluate(`(() => { const user = document.querySelector('.transcript-message--user'); const assistant = document.querySelector('.transcript-message--assistant'); const u = user.getBoundingClientRect(); const a = assistant.getBoundingClientRect(); const p = document.querySelector('.transcript').getBoundingClientRect(); return { user: u.right, userLeft: u.left, assistant: a.left, parentLeft: p.left, spine: parseFloat(getComputedStyle(user.closest('li')).paddingInlineStart), parentRight: p.right, width: u.width, overflow: document.documentElement.scrollWidth > innerWidth, receipt: user.querySelector('.transcript-message__receipt .delivery-status')?.dataset.state ?? '', identity: assistant.querySelector('.transcript-message__agent')?.textContent?.trim() ?? '', bubble: user.querySelector('.transcript-message__bubble')?.textContent ?? '', outside: user.querySelector('.transcript-message__receipt').getBoundingClientRect().top >= user.querySelector('.transcript-message__bubble').getBoundingClientRect().bottom, inHead: user.querySelector('.transcript-message__head') !== null } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, user: (decodeNumber)(record["user"]), userLeft: (decodeNumber)(record["userLeft"]), spine: (decodeNumber)(record["spine"]), assistant: (decodeNumber)(record["assistant"]), parentLeft: (decodeNumber)(record["parentLeft"]), parentRight: (decodeNumber)(record["parentRight"]), width: (decodeNumber)(record["width"]), overflow: (decodeBoolean)(record["overflow"]), receipt: (decodeString)(record["receipt"]), identity: (decodeString)(record["identity"]), bubble: (decodeString)(record["bubble"]), outside: (decodeBoolean)(record["outside"]), inHead: (decodeBoolean)(record["inHead"]) } })
      const pending = await inspect()
      expect(pending.user).toBeGreaterThan(pending.assistant)
      expect(pending.user).toBeCloseTo(pending.parentRight, 0)
      expect(pending.assistant).toBeCloseTo(pending.parentLeft + pending.spine, 0)
      expect(pending.userLeft).toBeGreaterThan(pending.assistant)
      expect(pending.width).toBeLessThan(350)
      expect(pending.overflow).toBe(false)
      expect(pending.receipt).toBe("queued")
      expect(pending.identity).toContain("God")
      expect(pending.bubble).not.toContain("You")
      expect(pending.outside).toBe(true)
      expect(pending.inHead).toBe(false)
      await page.evaluate(`document.querySelector('#admit').click()`)
      expect((await inspect()).receipt).toBe("sent")
      await page.evaluate(`document.querySelector('#consume').click()`)
      expect((await inspect()).receipt).toBe("read")
      await page.setViewport(320, 740)
      expect((await inspect()).overflow).toBe(false)
    } finally { await page.close() }
  })

  test("renders safe Markdown and error lines without internal observations", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-navigation')`); i++) await Bun.sleep(50)
      await page.evaluate(`document.querySelector('.transcript-tool--error .transcript-tool__toggle').click()`)
      const result = await page.evaluate(`(() => ({ unsafe: document.querySelectorAll('.transcript-md script, .transcript-md img, .transcript-md a[href^="javascript:"], .transcript-md a[href^="data:"]').length, table: document.querySelectorAll('.transcript-md table').length, code: document.querySelectorAll('.transcript-md__code').length, imageLinks: [...document.querySelectorAll('.transcript-md a')].filter(a => a.textContent === 'No image').length, rawHTML: document.querySelector('.transcript-md').textContent.includes('<script>alert(1)</script>'), structures: ['ol','ul ul','input[type=checkbox]','blockquote','hr','del'].every(selector => document.querySelector('.transcript-md ' + selector)), taskLabel: document.querySelector('.transcript-md li:has(input[type=checkbox])')?.textContent ?? '', observation: document.querySelector('.transcript-message__observation summary')?.textContent ?? '', error: document.querySelector('.transcript-tool__error')?.textContent ?? '', footer: document.querySelector('.transcript-message__footer')?.textContent ?? '' }))()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, unsafe: (decodeNumber)(record["unsafe"]), table: (decodeNumber)(record["table"]), code: (decodeNumber)(record["code"]), imageLinks: (decodeNumber)(record["imageLinks"]), rawHTML: (decodeBoolean)(record["rawHTML"]), structures: (decodeBoolean)(record["structures"]), taskLabel: (decodeString)(record["taskLabel"]), observation: (decodeString)(record["observation"]), error: (decodeString)(record["error"]), footer: (decodeString)(record["footer"]) } })
      expect(result.unsafe).toBe(0)
      expect(result.table).toBe(1)
      expect(result.code).toBe(1)
      expect(result.imageLinks).toBe(1)
      expect(result.rawHTML).toBe(true)
      expect(result.structures).toBe(true)
      expect(result.taskLabel.trim()).toBe("Verified task")
      expect(result.observation).toBe("")
      expect(result.error).toContain("↳ A very long JSON error")
      expect(result.footer).toContain("anthropic/Claude Opus 5 5 · high")
    } finally { await page.close() }
  })

  test("keeps transcript navigation clear of content and composer in both themes", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?navigation=1`)
      for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('.transcript-navigation')`); i++) await Bun.sleep(50)
      for (const theme of ["light", "dark"] as const) {
        await page.evaluate(`document.documentElement.dataset.theme = '${theme}'`)
        for (const [width, height] of [[390, 844], [820, 1180], [1024, 768], [1440, 900], [1920, 1080]]) {
          await page.setViewport(width!, height!)
          await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop = 0`)
          await Bun.sleep(600)
          const metrics = await page.evaluate(`(() => { const controls = document.querySelector('.transcript-navigation__controls').getBoundingClientRect(); const slot = document.querySelector('.conversation-jump-slot').getBoundingClientRect(); const todo = document.querySelector('.todo-panel__inner').getBoundingClientRect(); const composer = document.querySelector('.transcript-fixture__composer').getBoundingClientRect(); const rail = document.querySelector('.transcript-navigation__rail'); const tick = rail.querySelector('.transcript-navigation__tick').getBoundingClientRect(); const root = document.querySelector('.workspace__scroll').getBoundingClientRect(); const transcript = document.querySelector('.transcript-navigation').getBoundingClientRect(); return { overflow: document.documentElement.scrollWidth > innerWidth, controlHeight: controls.height, controlClear: slot.height === 0 && controls.bottom <= todo.top - 6 && controls.bottom <= composer.top - 6 && controls.right <= composer.right + 1 && controls.left >= transcript.left && (getComputedStyle(rail).display === 'none' || controls.top >= rail.getBoundingClientRect().bottom), railVisible: getComputedStyle(rail).display !== 'none', tickClear: tick.width > 0 && tick.left >= transcript.right && tick.right <= root.right, aligned: Math.abs(todo.left - transcript.left) <= 1 && Math.abs(composer.left - transcript.left) <= 1 && Math.abs(todo.right - composer.right) <= 1 && Math.abs(transcript.right - composer.right) <= 1 && (getComputedStyle(rail).display === 'none' || (rail.getBoundingClientRect().left >= transcript.right - 0.5 && rail.getBoundingClientRect().right <= innerWidth)) } })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, overflow: (decodeBoolean)(record["overflow"]), controlHeight: (decodeNumber)(record["controlHeight"]), controlClear: (decodeBoolean)(record["controlClear"]), railVisible: (decodeBoolean)(record["railVisible"]), tickClear: (decodeBoolean)(record["tickClear"]), aligned: (decodeBoolean)(record["aligned"]) } })
          expect(metrics.overflow).toBe(false)
          expect(metrics.aligned).toBe(true)
          expect(metrics.controlClear).toBe(true)
          expect(metrics.railVisible).toBe(width! >= 1024)
          if (width! >= 1024) expect(metrics.tickClear).toBe(true)
          expect(metrics.controlHeight).toBeGreaterThanOrEqual(36)
          await Bun.write(new URL(`../../../.cache/tmp/transcript-navigation-${theme}-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
          await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop = document.querySelector('.workspace__scroll').scrollHeight`)
          await Bun.sleep(100)
          expect(await page.evaluate(`(() => { const controls = document.querySelector('.transcript-navigation__controls').getBoundingClientRect(); const last = [...document.querySelectorAll('.transcript-navigation__item')].at(-1).getBoundingClientRect(); return controls.width > 0 && last.bottom <= controls.top })()`), `${width}x${height} last content stays above the jump control`).toBe(true)
          await Bun.write(new URL(`../../../.cache/tmp/transcript-navigation-${theme}-${width}x${height}-bottom.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        }
      }
      await page.setViewport(1024, 768)
      await page.setCoarsePointer(true)
      const coarse = await page.evaluate(`({ height: document.querySelector('.transcript-navigation__controls button').getBoundingClientRect().height, overflow: document.documentElement.scrollWidth > innerWidth })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), overflow: (decodeBoolean)(record["overflow"]) } })
      expect(coarse.height).toBeGreaterThanOrEqual(44)
      expect(coarse.overflow).toBe(false)
    } finally { await page.close() }
  }, 60_000)

  test("renders genuine Dot-originated steer prompts as right-aligned prompt bubbles while keeping non-steer notices unchanged", async () => {
    const page = await browser!.openPage()
    try {
      for (const theme of ["dark", "light"] as const) {
        for (const [width, height] of [[1440, 900], [390, 844]] as const) {
          await page.setViewport(width, height)
          await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?dot-steer=1&theme=${theme}`)
          for (let i = 0; i < 40 && !await page.evaluate(`document.querySelector('[data-message-id="msg_dot_steer_argo"] .transcript-message__bubble')`); i++) await Bun.sleep(50)
          const state = await page.evaluate(`(() => {
            const human = document.querySelector('[data-message-id="msg_human"] article')
            const humanBubble = human.querySelector('.transcript-message__bubble')
            const steer = document.querySelector('[data-message-id="msg_dot_steer_argo"] article')
            const steerBubble = steer.querySelector('.transcript-message__bubble')
            const track = document.querySelector('.transcript').getBoundingClientRect()
            const hRect = humanBubble.getBoundingClientRect()
            const sRect = steerBubble.getBoundingClientRect()
            const goal = document.querySelector('[data-message-id="msg_goal_steer"] article')
            const peer = document.querySelector('[data-message-id="msg_dot_peer"] article')
            const snapshot = document.querySelector('[data-message-id="msg_side_snapshot"] article')
            const ticks = [...document.querySelectorAll('.transcript-navigation__tick')].map(tick => tick.getAttribute('aria-label'))
            return {
              steerClasses: [...steer.classList],
              steerLabel: steer.getAttribute('aria-label'),
              steerText: steerBubble.querySelector('.transcript-message__bubble-text').textContent.trim(),
              steerReceipt: steer.querySelector('.transcript-message__receipt')?.textContent?.trim() ?? '',
              steerOrigin: steer.querySelector('.transcript-message__bubble > .transcript-message__origin')?.getAttribute('aria-label') ?? '',
              steerVisibleText: steer.innerText.includes('Dot steer'),
              steerBg: getComputedStyle(steerBubble).backgroundColor,
              humanBg: getComputedStyle(humanBubble).backgroundColor,
              steerRightDelta: Math.abs(sRect.right - hRect.right),
              trackRightDelta: Math.abs(sRect.right - track.right),
              steerWidthLessThanTrack: sRect.width < track.width,
              hasSystemRow: steer.querySelector('.transcript-message__system') !== null,
              hasHiddenEmpty: document.querySelector('[data-message-id="msg_dot_steer_empty"]') !== null,
              goalNotice: goal.querySelector('.transcript-notice--goal') !== null && goal.querySelector('.transcript-message__bubble') === null,
              peerSection: peer.querySelector('h3')?.textContent?.includes('external peer') && peer.querySelector('.transcript-message__bubble') === null,
              snapshotSystem: snapshot.querySelector('.transcript-message__system')?.textContent?.trim() === 'Parent session history snapshot',
              ticks,
              overflow: document.documentElement.scrollWidth > innerWidth,
            }
          })()`, decodeRecord)
          expect(state["steerClasses"]).toContain("transcript-message--synthetic")
          expect(state["steerClasses"]).toContain("transcript-message--user")
          expect(state["steerLabel"]).toBe("Dot steer prompt")
          expect(state["steerText"]).toBe("Install and verify the pinned official Argo CD MCP in Work project config by checking the project settings and docs first.")
          expect(state["steerReceipt"]).toBe("")
          expect(state["steerOrigin"]).toBe("ChatGPT")
          expect(state["steerVisibleText"]).toBe(false)
          expect(state["steerBg"]).toBe(state["humanBg"])
          expect(decodeNumber(state["steerRightDelta"])).toBeLessThanOrEqual(1)
          expect(decodeNumber(state["trackRightDelta"])).toBeLessThanOrEqual(1)
          expect(state["steerWidthLessThanTrack"]).toBe(true)
          expect(state["hasSystemRow"]).toBe(false)
          expect(state["hasHiddenEmpty"]).toBe(false)
          expect(state["goalNotice"]).toBe(true)
          expect(state["peerSection"]).toBe(true)
          expect(state["snapshotSystem"]).toBe(true)
          expect(state["ticks"]).toEqual([
            "Go to prompt: Check the claim decisions and readiness log.",
            "Go to prompt: Install and verify the pinned official Argo CD MCP in Work project config by checking the…",
          ])
          expect(state["overflow"]).toBe(false)
          await Bun.write(new URL(`../../../.cache/tmp/dot-steer-bubble-${theme}-${width}x${height}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        }
      }
    } finally { await page.close() }
  }, 30_000)
})
