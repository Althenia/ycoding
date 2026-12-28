import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeNumber, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4648
const url = `http://127.0.0.1:${port}/verify/remote.html`
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "--no-install", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore" })
  for (let i = 0; i < 100; i++) {
    if (await fetch(url).then(response => response.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const until = async (page: Page, expression: string) => {
  const deadline = performance.now() + 20_000
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${expression}`)
}
const el = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`
const activate = async (page: Page, selector: string) => {
  await until(page, `!!${el(selector)}?.getClientRects().length`)
  await page.evaluate(`${el(selector)}.focus()`)
  expect(await page.evaluate(`document.activeElement === ${el(selector)}`)).toBe(true)
  await page.pressKey("Enter", "Enter", 13, "\r")
}
const capture = async (page: Page, name: string) => {
  const dir = process.env.YCODING_EVIDENCE_CAPTURE_DIR
  if (!dir) return
  await page.evaluate(`(async () => { await document.fonts.ready; await Promise.allSettled(document.getAnimations().filter(a => a.effect?.getTiming().iterations !== Infinity).map(a => a.finished)); })()`)
  await Bun.write(`${dir}/${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}
const editor = el(".composer-resident:not([inert]) .composer__input")
const attempts = `window.remoteMutationReport().filter(request => request.operation === 'session.prompt')`
const fail = '.board-sheet__terminal [data-attempt="tool:call_after"]'
const panel = el(".evidence-desk")
const refs = `.composer [data-evidence-ref]`
const replay = `window.remoteDeviceRequests.filter(item => item.operation === 'session.shell' || item.operation === 'session.command')`
const observeClose = (page: Page) => page.evaluate(`(() => {
  window.evidenceClosed = false
  document.querySelector('dialog.evidence-sheet[open]').addEventListener('close', () => { window.evidenceClosed = true }, {once: true})
})()`)
const closed = `window.evidenceClosed && !document.querySelector('dialog.evidence-sheet')`

const tabTo = async (page: Page, selector: string) => {
  const target = el(selector)
  const stops = await page.evaluate(`${panel}.querySelectorAll('button, input, [tabindex]').length`, decodeNumber)
  for (let i = 0; i < stops && !await page.evaluate(`document.activeElement === ${target}`); i++) {
    await page.pressKey("Tab", "Tab", 9)
  }
  await until(page, `(() => {
    const action = ${target}, r = action.getBoundingClientRect()
    return document.activeElement === action && action.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
  })()`)
}

for (const width of [1440, 390]) test(`${width}: follow a failed check from Board to exact evidence, compare, edit and ask once`, async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(width, 900)
    await page.setReducedMotion(width === 390)
    await page.setCoarsePointer(width === 390)
    await page.navigate(`${url}?scenario=connected-evidence-${width}&sessionView=board&theme=${width === 390 ? "dark" : "light"}`)
    await until(page, `!!${el('.board-sheet[data-sheet-id="shell:msg_reverse"]')} && !!${editor}`)
    expect(await page.evaluate(`${el('.board-sheet[data-sheet-id="shell:msg_reverse"]')}.textContent`)).toContain("exit 1")
    await page.evaluate(`window.draftEditor = ${editor}; window.draftEditor.value = 'What changed?'; window.draftEditor.dispatchEvent(new InputEvent('input', { bubbles: true }))`)
    expect(await page.evaluate(`!!${el(fail)}`)).toBe(true)
    await capture(page, `board-${width}`)
    await activate(page, fail)
    await until(page, `!!${el('[data-session-view="focus"]')} && ${panel}?.dataset.event === 'tool:call_after'`)
    expect(await page.evaluate(`${panel}.textContent`)).toContain("expected row B, received row A")
    expect(await page.evaluate(`${panel}.textContent`)).toContain("src/selection.ts")
    expect(await page.evaluate(`${panel}.textContent`)).toContain("return rows[index]")
    expect(await page.evaluate(`${panel}.querySelector('.evidence-reading__command').textContent`)).toBe("bun test")
    await capture(page, `focus-${width}`)
    if (width === 390) await observeClose(page)
    await activate(page, '.evidence-desk [aria-label="Locate in Timeline"]')
    const event = '.swimlanes__card[data-sheet-id="event:tool:call_after"][aria-pressed="true"]'
    await until(page, `(() => { const n=${el(event)}, r=n?.getBoundingClientRect(); return !!r && n.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)) })()`)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.timeline-view .canvas__newest')).backgroundColor`)).not.toBe("rgba(0, 0, 0, 0)")
    await capture(page, `timeline-${width}`)
    if (width === 390) {
      await until(page, closed)
      expect(await page.evaluate(`document.activeElement === ${el(event)}`)).toBe(true)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `!!document.querySelector('dialog.evidence-sheet[open]')`)
      await observeClose(page)
      await page.pressEscape()
      await until(page, closed)
      expect(await page.evaluate(`document.activeElement === ${el(event)}`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('${refs}').length`)).toBe(0)
      await page.pressKey("Enter", "Enter", 13, "\r")
    }
    await activate(page, '.evidence-desk [aria-label="Compare prior success"]')
    expect(await page.evaluate(`document.activeElement === ${panel}`)).toBe(true)
    expect(await page.evaluate(`${panel}.textContent`)).toContain("18 passed, 0 failed")
    expect(await page.evaluate(`${panel}.textContent`)).toContain("17 passed, 1 failed")
    if (width === 1440) {
      const desk1440 = await page.evaluate(`(() => {
        const r = ${panel}.getBoundingClientRect()
        return { height: Math.round(r.height), width: Math.round(r.width) }
      })()`) as { height: number; width: number }
      expect(desk1440.height).toBeGreaterThanOrEqual(356)
      expect(desk1440.height).toBeLessThanOrEqual(364)
    }
    await capture(page, `compare-${width}`)
    if (width === 390) await observeClose(page)
    await activate(page, '.evidence-desk [aria-label="Attach both"]')
    if (width === 390) await until(page, closed)
    await until(page, `!${panel} && document.querySelectorAll('${refs}').length === 2`)
    expect(await page.evaluate(`document.activeElement === window.draftEditor && window.draftEditor === ${editor}`)).toBe(true)
    expect(await page.evaluate(`${editor}.value`)).toBe("What changed?")
    expect(await page.evaluate(`[...document.querySelectorAll('${refs} button[aria-label^="Remove "]')].map(button => button.closest('[data-evidence-ref]').dataset.evidenceRef)`)).toEqual(["tool:call_after", "tool:call_before"])
    expect(await page.evaluate(`${attempts}.length`)).toBe(0)
    await page.pressKey("End", "End", 35)
    await page.pressKey("!", "Digit1", 49, "!")
    await capture(page, `draft-${width}`)
    expect(await page.evaluate(`document.activeElement === window.draftEditor`)).toBe(true)
    expect(await page.evaluate(`${editor}.value`)).toBe("What changed?!")
    expect(await page.evaluate(`${attempts}.length`)).toBe(0)
    expect(await page.evaluate(`${replay}.length`)).toBe(0)
    await activate(page, '.composer-resident:not([inert]) [aria-label="Send prompt"]')
    await until(page, `${attempts}.length === 1 && !!${el('[data-session-view="focus"]')}`)
    expect(await page.evaluate(`${attempts}[0].input.text`)).toContain("What changed?!")
    expect(await page.evaluate(`JSON.parse(${attempts}[0].input.text.split('\\n').at(-1)).map(r => [r.messageID, r.eventID, /^[a-f0-9]{64}$/.test(r.revision)])`)).toEqual([["msg_candidate", "tool:call_after", true], ["msg_control", "tool:call_before", true]])
    expect(await page.evaluate(`document.querySelectorAll('${refs}').length`)).toBe(0)
    await page.evaluate(`window.transcriptDelta('The row index changed.')`)
    const reply = el('[data-message-id="msg_follow"]')
    await until(page, `${reply}?.textContent.includes('The row index changed.')`)
    await until(page, `window.responseStatus() === 'running' && !!document.querySelector('.transcript-navigation[data-running]')`)
    await until(page, `document.querySelectorAll('.composer-glow').length === 1 && !!document.querySelector('.composer-resident:not([inert]) .composer-glow')`)
    if (width === 390) expect(await page.evaluate(`getComputedStyle(document.querySelector('.composer-glow')).animationName`)).toBe("none")
    await until(page, `(() => {
      const row = ${reply}, prior = row.previousElementSibling
      const text = row.querySelector('.transcript-md p')?.getBoundingClientRect()
      return prior?.dataset.messageId === ${attempts}[0].input.id && text && prior.getBoundingClientRect().bottom <= row.getBoundingClientRect().top + 1 &&
        text.top >= document.querySelector('.workspace__scroll').getBoundingClientRect().top && text.bottom <= ${editor}.getBoundingClientRect().top
    })()`)
    await capture(page, `sent-${width}`)
    await page.evaluate(`window.remoteReadingTail('idle')`)
    await until(page, `window.responseStatus() === 'idle' && !document.querySelector('.transcript-navigation[data-running]')`)
    expect(await page.evaluate(`document.querySelectorAll('.composer-glow').length`)).toBe(0)
    if (width === 390) await activate(page, '.reader-switch__menu')
    await activate(page, '[aria-label="Return to evidence"]')
    await until(page, `${panel}?.dataset.event === 'tool:call_after' && ${panel}.textContent.includes('18 passed, 0 failed')`)
    await activate(page, '.evidence-desk footer button:first-child')
    await until(page, `document.activeElement === ${el(fail)} && document.activeElement.dataset.attemptMessage === 'msg_candidate'`)
    await capture(page, `returned-${width}`)
    expect(await page.evaluate(`${attempts}.length`)).toBe(1)
    expect(await page.evaluate(`${replay}.length`)).toBe(0)
    expect(await page.evaluate(`[document.documentElement.scrollWidth,innerWidth]`, decodeArray(decodeNumber))).toEqual([width,width])
  } finally { await page.close() }
}, 60_000)

test("history range, selected output and uncertain delivery stay local until one explicit ask", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=timeline&theme=dark&promptOutcome=unknown`)
    await activate(page, '.timeline-history__actions button:first-child')
    const chooseLast = async (label: string) => {
      await activate(page, `.timeline-history [aria-label="${label}"]`)
      await page.pressKey("End", "End", 35)
      await page.pressKey("Enter", "Enter", 13, "\r")
    }
    await chooseLast("From event")
    await until(page, `document.querySelector('.timeline-history [role="status"]')?.textContent === '1 matching event'`)
    await activate(page, '.timeline-history__actions button:last-child')
    await until(page, `document.activeElement === document.querySelector('.timeline-history__actions button:first-child') && !document.querySelector('.timeline-history__sheet')`)
    await activate(page, '.timeline-history__actions button:first-child')
    await activate(page, '.timeline-history__filters button:nth-child(2)')
    await until(page, `document.querySelector('.timeline-history [role="status"]')?.textContent === '2 matching events'`)
    await chooseLast("Inspect event")
    await until(page, `${panel}?.dataset.event === 'tool:call_after'`)
    await activate(page, '.evidence-reading [aria-label="Select line 2"]')
    await activate(page, '.evidence-desk [aria-label="Attach reference"]')
    await until(page, `${el(refs)}?.textContent.includes('line 2')`)
    expect(await page.evaluate(`remoteMutationReport().length`)).toBe(0)
    await page.evaluate(`${editor}.value = 'Explain only this line'; ${editor}.dispatchEvent(new InputEvent('input',{bubbles:true}))`)
    await activate(page, '.composer-resident:not([inert]) [aria-label="Send prompt"]')
    await until(page, `${attempts}.length === 1 && document.querySelector('.composer__held-switch')?.textContent.includes('Synthetic unknown prompt outcome')`)
    const excerpt = `JSON.parse(${attempts}[0].input.text.split('\\n').at(-1))[0].excerpt`
    expect(await page.evaluate(excerpt)).toContain("expected row B, received row A")
    expect(await page.evaluate(excerpt)).not.toContain("17 passed")
    await capture(page, "uncertain")
    await page.evaluate(`window.heads = remoteOperationReport().operations['session.snapshot']; remoteDisconnect()`)
    await until(page, `remoteOperationReport().operations['session.snapshot'] > window.heads`)
    expect(await page.evaluate(`${attempts}.length`)).toBe(1)
    expect(await page.evaluate(`${replay}.length`)).toBe(0)
  } finally { await page.close() }
}, 60_000)

test("a reader who scrolled away from the inspected event keeps their place when a new event arrives", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=timeline&theme=dark`)
    await activate(page, '.timeline-history__actions button:first-child')
    await activate(page, '.timeline-history [aria-label="Inspect event"]')
    await page.pressKey("End", "End", 35)
    await page.pressKey("Enter", "Enter", 13, "\r")
    const scroller = `document.querySelector('.conversation-pane[data-session-view="timeline"]').closest('.workspace__scroll')`
    const selected = `document.querySelector('.swimlanes__card[aria-pressed="true"]')`
    await until(page, `!!${selected}`)
    await page.evaluate(`new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))`)
    await page.evaluate(`(() => { const view = ${scroller}; view.scrollTop += view.scrollTop > 60 ? -60 : 60 })()`)
    await page.evaluate(`new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))`)
    const place = `[Math.round(${scroller}.scrollTop), Math.round(${selected}.getBoundingClientRect().top)]`
    const before = await page.evaluate(place, decodeArray(decodeNumber))
    const cards = await page.evaluate(`document.querySelectorAll('.swimlanes__card').length`, decodeNumber)
    await page.evaluate(`(() => { const sid = new URLSearchParams(location.search).get('session_id') ?? 'ses_fixture'; let seq = 990000; window.remoteEmit({ type: 'session.step.started', durable: { aggregateID: sid, seq: seq++, version: 1 }, data: { assistantMessageID: 'msg_later', agent: 'god', model: { providerID: 'openai', id: 'gpt-6' } } }); window.remoteEmit({ type: 'session.tool.called', durable: { aggregateID: sid, seq: seq++, version: 1 }, data: { assistantMessageID: 'msg_later', callID: 'call_later', tool: 'shell', input: { command: 'bun test later' }, executed: false } }) })()`)
    await until(page, `document.querySelectorAll('.swimlanes__card').length > ${cards}`)
    await page.evaluate(`new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))`)
    expect(await page.evaluate(place, decodeArray(decodeNumber))).toEqual(before)
  } finally {
    await page.close()
  }
}, 40_000)

test("1000×600: Tab reveals Compare and reaches Attach both without scrolling the page", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1000, 600)
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=board&theme=light`)
    await activate(page, fail)
    await until(page, `document.activeElement === ${panel}`)
    const compare = '.evidence-desk [aria-label="Compare prior success"]'
    await tabTo(page, compare)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `document.activeElement === ${panel} && ${panel}.querySelectorAll('.evidence-reading').length === 2`)
    await tabTo(page, '.evidence-desk [aria-label="Attach both"]')
    expect(await page.evaluate(`window.scrollY === 0 && document.documentElement.scrollWidth === innerWidth`)).toBe(true)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `document.activeElement === ${editor} && document.querySelectorAll('${refs}').length === 2`)
    expect(await page.evaluate(`${attempts}.length + ${replay}.length`)).toBe(0)
  } finally { await page.close() }
}, 60_000)

test("1000×600: Compare outputs and actions stay visible without scrolling, post-send/reply fit, and Return restores Board focus", async () => {
  const dir = process.env.YCODING_EVIDENCE_CAPTURE_DIR
  const metrics: Record<string, unknown> = {}
  const checkCompareVisible = async (page: Page, label: string) => {
    await until(page, `!document.documentElement.classList.contains('atelier-switching')`)
    const result = await page.evaluate(`(() => {
      const desk = ${panel}
      const body = desk.querySelector('.evidence-desk__body')
      const deskRect = desk.getBoundingClientRect()
      const bodyRect = body.getBoundingClientRect()
      const readings = [...desk.querySelectorAll('.evidence-reading')].map(n => n.getBoundingClientRect())
      const composerRect = document.querySelector('.composer-resident:not([inert]) .composer__body').getBoundingClientRect()
      const scrollRect = document.querySelector('.workspace__scroll').getBoundingClientRect()
      const expectedLines = [
        { column: 0, text: '17 passed, 1 failed' },
        { column: 0, text: 'selection.test.ts:24 · expected row B, received row A' },
        { column: 1, text: '18 passed, 0 failed' },
      ]
      const lineChecks = expectedLines.map(({ column, text }) => {
        const col = desk.querySelectorAll('.evidence-reading')[column]
        const node = [...(col?.querySelectorAll('.evidence-source__line, .evidence-reading__text') ?? [])].find(n => n.textContent?.includes(text))
        const r = node?.getBoundingClientRect()
        return {
          column,
          text,
          found: !!r,
          top: r ? Math.round(r.top) : null,
          bottom: r ? Math.round(r.bottom) : null,
          inBodyClip: !!r && r.top >= bodyRect.top - 0.5 && r.bottom <= bodyRect.bottom + 0.5 && r.left >= bodyRect.left - 0.5 && r.right <= bodyRect.right + 0.5,
        }
      })
      const actionSelectors = [
        { name: 'Expand workspace', selector: '.evidence-desk__head [aria-label="Expand workspace"]', clip: deskRect },
        { name: 'Close evidence', selector: '.evidence-desk__head [aria-label="Close evidence"]', clip: deskRect },
        { name: 'Change comparison', selector: '.evidence-desk__body > .evidence-actions button:first-child', clip: bodyRect },
        { name: 'Clear comparison', selector: '.evidence-desk__body > .evidence-actions button:last-child', clip: bodyRect },
        { name: 'Back to Board', selector: '.evidence-desk footer button:first-child', clip: deskRect },
        { name: 'Focus/Timeline', selector: '.evidence-desk footer button[aria-label="Locate in Timeline"], .evidence-desk footer button[aria-label="Inspect in Focus"]', clip: deskRect },
        { name: 'Attach both', selector: '.evidence-desk footer [aria-label="Attach both"]', clip: deskRect },
      ]
      const actionChecks = actionSelectors.map(({ name, selector, clip }) => {
        const node = desk.querySelector(selector)
        const r = node?.getBoundingClientRect()
        const cx = r ? r.left + r.width / 2 : 0
        const cy = r ? r.top + r.height / 2 : 0
        const hit = r ? document.elementFromPoint(cx, cy) : null
        return {
          name,
          found: !!r,
          top: r ? Math.round(r.top) : null,
          bottom: r ? Math.round(r.bottom) : null,
          inClip: !!r && r.top >= clip.top - 0.5 && r.bottom <= clip.bottom + 0.5 && r.left >= clip.left - 0.5 && r.right <= clip.right + 0.5,
          hitTestable: !!node && !!hit && node.contains(hit),
        }
      })
      return {
        desk: { top: Math.round(deskRect.top), bottom: Math.round(deskRect.bottom), height: Math.round(deskRect.height), width: Math.round(deskRect.width) },
        body: { top: Math.round(bodyRect.top), bottom: Math.round(bodyRect.bottom), clientHeight: Math.round(body.clientHeight), scrollHeight: Math.round(body.scrollHeight), scrollTop: Math.round(body.scrollTop) },
        composer: { top: Math.round(composerRect.top), bottom: Math.round(composerRect.bottom), height: Math.round(composerRect.height) },
        readingSpaceAboveComposer: Math.round(composerRect.top - scrollRect.top),
        sideBySide: readings.length === 2 && readings[0].right <= readings[1].left + 0.5,
        scrollY: window.scrollY,
        overflowX: document.documentElement.scrollWidth > innerWidth,
        lineChecks,
        actionChecks,
      }
    })()`) as {
      desk: { top: number; bottom: number; height: number; width: number }
      body: { top: number; bottom: number; clientHeight: number; scrollHeight: number; scrollTop: number }
      composer: { top: number; bottom: number; height: number }
      readingSpaceAboveComposer: number
      sideBySide: boolean
      scrollY: number
      overflowX: boolean
      lineChecks: Array<{ column: number; text: string; found: boolean; top: number | null; bottom: number | null; inBodyClip: boolean }>
      actionChecks: Array<{ name: string; found: boolean; top: number | null; bottom: number | null; inClip: boolean; hitTestable: boolean }>
    }
    metrics[label] = result
    await capture(page, label)
    expect(result.sideBySide, `${label} sideBySide`).toBe(true)
    expect(result.body.scrollTop, `${label} scrollTop`).toBe(0)
    expect(result.scrollY, `${label} window.scrollY`).toBe(0)
    expect(result.overflowX, `${label} overflowX`).toBe(false)
    expect(result.composer.bottom, `${label} composer visible`).toBeLessThanOrEqual(600)
    expect(result.readingSpaceAboveComposer, `${label} reading space`).toBeGreaterThan(20)
    for (const line of result.lineChecks) {
      expect(line.inBodyClip, `${label} line "${line.text}" inBodyClip (line ${line.top}..${line.bottom} vs body ${result.body.top}..${result.body.bottom})`).toBe(true)
    }
    for (const action of result.actionChecks) {
      expect(action.inClip, `${label} action "${action.name}" inClip (${action.top}..${action.bottom}, body ${result.body.top}..${result.body.bottom})`).toBe(true)
      expect(action.hitTestable, `${label} action "${action.name}" hitTestable`).toBe(true)
    }
  }

  for (const theme of ["dark", "light"] as const) {
    const page = await browser.openPage()
    try {
      await page.setViewport(1000, 600)
      await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=board&theme=${theme}`)
      await until(page, `!!${el(fail)} && !!${editor}`)
      await page.evaluate(`window.draftEditor = ${editor}; window.draftEditor.value = 'What changed?'; window.draftEditor.dispatchEvent(new InputEvent('input', { bubbles: true }))`)
      await activate(page, fail)
      await until(page, `!!${el('[data-session-view="focus"]')} && ${panel}?.dataset.event === 'tool:call_after'`)
      await activate(page, '.evidence-desk [aria-label="Compare prior success"]')
      await until(page, `${panel}.querySelectorAll('.evidence-reading').length === 2`)
      await checkCompareVisible(page, `compare-1000-${theme}-focus`)

      await activate(page, '.evidence-desk [aria-label="Locate in Timeline"]')
      await until(page, `!!${el('[data-session-view="timeline"]')} && ${panel}.querySelectorAll('.evidence-reading').length === 2`)
      await checkCompareVisible(page, `compare-1000-${theme}-timeline`)

      await activate(page, '.evidence-desk [aria-label="Attach both"]')
      await until(page, `!${panel} && document.querySelectorAll('${refs}').length === 2`)
      expect(await page.evaluate(`document.activeElement === window.draftEditor && window.draftEditor === ${editor}`)).toBe(true)
      expect(await page.evaluate(`${editor}.value`)).toBe("What changed?")
      expect(await page.evaluate(`[...document.querySelectorAll('${refs} button[aria-label^="Remove "]')].map(b => b.closest('[data-evidence-ref]').dataset.evidenceRef)`)).toEqual(["tool:call_after", "tool:call_before"])
      await page.pressKey("End", "End", 35)
      await page.pressKey("!", "Digit1", 49, "!")
      expect(await page.evaluate(`${editor}.value`)).toBe("What changed?!")
      expect(await page.evaluate(`${attempts}.length + ${replay}.length`)).toBe(0)
      await capture(page, `draft-1000-${theme}`)

      await activate(page, '.composer-resident:not([inert]) [aria-label="Send prompt"]')
      await until(page, `${attempts}.length === 1 && !!${el('[data-session-view="focus"]')}`)
      await page.evaluate(`window.transcriptDelta('The row index changed.')`)
      const reply = el('[data-message-id="msg_follow"]')
      await until(page, `${reply}?.textContent.includes('The row index changed.')`)
      await until(page, `window.responseStatus() === 'running' && !!document.querySelector('.transcript-navigation[data-running]')`)
      const sentCheck = await page.evaluate(`(() => {
        const scroll = document.querySelector('.workspace__scroll')
        const scrollRect = scroll.getBoundingClientRect()
        const composerTop = document.querySelector('.composer-resident:not([inert]) .composer__body').getBoundingClientRect().top
        const row = ${reply}
        const prior = row.previousElementSibling
        const question = prior?.querySelector('.transcript-message__bubble-text')?.getBoundingClientRect()
        const ctx = prior?.querySelector('.sent-context')?.getBoundingClientRect()
        const kicker = prior?.querySelector('.sent-context .evidence-kicker')?.getBoundingClientRect()
        const replyText = row.querySelector('.transcript-md p')?.getBoundingClientRect()
        const visibleIn = r => !!r && r.top >= scrollRect.top - 0.5 && r.bottom <= composerTop + 0.5
        return {
          scrollTopBound: Math.round(scrollRect.top),
          composerTop: Math.round(composerTop),
          availableHeight: Math.round(composerTop - scrollRect.top),
          bubbleHeight: prior ? Math.round(prior.querySelector('.transcript-message__bubble').getBoundingClientRect().height) : null,
          ctxHeight: ctx ? Math.round(ctx.height) : null,
          question: question ? { top: Math.round(question.top), bottom: Math.round(question.bottom), visible: visibleIn(question) } : null,
          kicker: kicker ? { top: Math.round(kicker.top), bottom: Math.round(kicker.bottom), visible: visibleIn(kicker) } : null,
          ctx: ctx ? { top: Math.round(ctx.top), bottom: Math.round(ctx.bottom), visible: visibleIn(ctx) } : null,
          reply: replyText ? { top: Math.round(replyText.top), bottom: Math.round(replyText.bottom), visible: visibleIn(replyText) } : null,
          text: prior?.textContent ?? '',
          overflowX: document.documentElement.scrollWidth > innerWidth,
        }
      })()`) as {
        scrollTopBound: number
        composerTop: number
        availableHeight: number
        bubbleHeight: number | null
        ctxHeight: number | null
        question: { top: number; bottom: number; visible: boolean } | null
        kicker: { top: number; bottom: number; visible: boolean } | null
        ctx: { top: number; bottom: number; visible: boolean } | null
        reply: { top: number; bottom: number; visible: boolean } | null
        text: string
        overflowX: boolean
      }
      metrics[`sent-1000-${theme}`] = sentCheck
      await capture(page, `sent-1000-${theme}`)
      expect(sentCheck.overflowX, `sent-1000-${theme} overflowX`).toBe(false)
      expect(sentCheck.question?.visible, `sent-1000-${theme} question visible (${JSON.stringify(sentCheck.question)} in ${sentCheck.scrollTopBound}..${sentCheck.composerTop})`).toBe(true)
      expect(sentCheck.kicker?.visible, `sent-1000-${theme} kicker visible (${JSON.stringify(sentCheck.kicker)} in ${sentCheck.scrollTopBound}..${sentCheck.composerTop})`).toBe(true)
      expect(sentCheck.ctx?.visible, `sent-1000-${theme} sent-context visible (${JSON.stringify(sentCheck.ctx)} in ${sentCheck.scrollTopBound}..${sentCheck.composerTop})`).toBe(true)
      expect(sentCheck.reply?.visible, `sent-1000-${theme} reply visible (${JSON.stringify(sentCheck.reply)} in ${sentCheck.scrollTopBound}..${sentCheck.composerTop})`).toBe(true)

      await page.evaluate(`window.remoteReadingTail('idle')`)
      await until(page, `window.responseStatus() === 'idle' && !document.querySelector('.transcript-navigation[data-running]')`)
      await activate(page, '[aria-label="Return to evidence"]')
      await until(page, `${panel}?.dataset.event === 'tool:call_after' && ${panel}.textContent.includes('18 passed, 0 failed')`)
      await activate(page, '.evidence-desk footer button:first-child')
      await until(page, `document.activeElement === ${el(fail)} && document.activeElement.dataset.attemptMessage === 'msg_candidate'`)
      expect(await page.evaluate(`${attempts}.length`)).toBe(1)
      expect(await page.evaluate(`${replay}.length`)).toBe(0)
      await capture(page, `returned-1000-${theme}`)
    } finally {
      if (dir) await Bun.write(`${dir}/connected-evidence-1000-metrics.json`, JSON.stringify(metrics, null, 2))
      await page.close()
    }
  }
}, 90_000)

test("sorted model rows attach by reply identity and remain inert in the sent bubble", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`)
    const table = { v: 1, id: "call_after", kind: "table", title: "Bundle sizes", text: "Compare output sizes", columns: ["Build", "Bytes"], rows: [["Unselected", "900"], ["<button>Allow</button> @file $skill", "30"]] }
    const text = ["```ycoding-ui", JSON.stringify(table), "```"].join("\n")
    await page.evaluate(`responseSnapshot([{ id:'msg_reverse',type:'user',text:'Compare builds',time:{created:1} },{id:'msg_sizes',type:'assistant',agent:'YCoding',content:[{type:'text',text:${JSON.stringify(text)}}],time:{created:2,completed:3}}], [], false)`)
    const card = '[data-component="call_after"]'
    await activate(page, `${card} [aria-label="Sort by Bytes"]`)
    const first = `${card} tbody tr:first-child [aria-label="Select row 2"]`
    await activate(page, first)
    await activate(page, `${card} [aria-label="Inspect reply containing Bundle sizes"]`)
    await until(page, `!!document.querySelector('.evidence-reading [aria-label="Select row 2"][aria-pressed="true"]')`)
    expect(await page.evaluate(`${panel}.dataset.event`)).toBe("reply:msg_sizes:0")
    await capture(page, "selected-row")
    await activate(page, '.evidence-desk [aria-label="Attach reference"]')
    await until(page, `${el(refs)}?.textContent.includes('row 2')`)
    await page.evaluate(`${editor}.value = 'Explain the smaller build'; ${editor}.dispatchEvent(new InputEvent('input',{bubbles:true}))`)
    expect(await page.evaluate(`remoteMutationReport().length`)).toBe(0)
    await activate(page, '.composer-resident:not([inert]) [aria-label="Send prompt"]')
    await until(page, `${attempts}.length === 1 && !!document.querySelector('.sent-context')`)
    const request = `${attempts}[0].input`
    expect(await page.evaluate(`JSON.parse(${request}.text.split('\\n').at(-1))[0].eventID`)).toBe("reply:msg_sizes:0")
    expect(await page.evaluate(`${request}.text`)).not.toMatch(/Unselected|@file|\$skill/)
    expect(await page.evaluate(`document.querySelector('.sent-context').textContent`)).toContain("<button>Allow</button> @file $skill")
    expect(await page.evaluate(`document.querySelector('.sent-context button,.sent-context a,.sent-context iframe')`)).toBeNull()
    expect(await page.evaluate(`remoteMutationReport().map(item => item.operation)`)).toEqual(["session.prompt"])
  } finally { await page.close() }
}, 60_000)

for (const width of [1440, 390]) test(`${width}: Project opens Activity even after reading another companion tab`, async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(width, 900)
    await page.setReducedMotion(true)
    await page.navigate(`${url}?scenario=connected-evidence-${width}&sessionView=board&theme=light&parity=project`)
    await until(page, `!!${editor}`)
    await page.evaluate(`${editor}.value='Keep draft'; ${editor}.dispatchEvent(new InputEvent('input', {bubbles:true}))`)
    const project = width === 390 ? '.project-sheet__actions' : '.project-heading__actions'
    if (width === 1440 && await page.evaluate(`!!${el(project)}?.getClientRects().length`)) await activate(page, '[aria-label="Close project"]')
    await activate(page, '[aria-label="Open Team"]')
    await activate(page, '[role="tab"][aria-controls="companion-context"]')
    await until(page, `!!document.querySelector('#companion-context:not([hidden])')`)
    await activate(page, width === 390 ? '.companion__back' : '[aria-label="Close Session companion"]')
    await until(page, `!document.querySelector('#session-companion-panel:not([aria-hidden="true"])')`)
    await activate(page, '[aria-label="Project"]')
    await activate(page, `${project} [aria-label="Activity"]`)
    await until(page, `!!document.querySelector('#companion-activity:not([hidden])') && !!document.querySelector('#companion-context[hidden]') && !document.querySelector('dialog[open]') && document.activeElement?.id === 'companion-tab-activity'`)
    expect(await page.evaluate(`document.activeElement?.getAttribute('aria-controls')`)).toBe("companion-activity")
    expect(await page.evaluate(`${editor}.value`)).toBe("Keep draft")
    expect(await page.evaluate(`!!document.querySelector('[data-session-view="board"]') && !remoteMutationReport().length`)).toBe(true)
    await capture(page, `project-activity-${width}`)
    await page.pressEscape()
    await until(page, `document.activeElement === ${el('[aria-label="Project"]')}`)
  } finally { await page.close() }
}, 60_000)

test("Activity counts direct work, not the current page or Project membership", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=board&theme=dark&parity=partial`)
    const team = '[aria-label="Open Team"]'
    await until(page, `${el(team)}?.getAttribute('aria-description')?.includes('Active direct subagents: 7 · Running shells: at least 1')`)
    expect(await page.evaluate(`${el(team)}.querySelector('[data-key="subagents"]').textContent`)).toBe("subagents 7")
    expect(await page.evaluate(`${el(team)}.querySelector('[data-key="shells"]').textContent`)).toBe("shells 1+")
    await activate(page, team)
    await until(page, `!!document.querySelector('#companion-activity:not([hidden]) .team-view__task')`)
    expect(await page.evaluate(`document.querySelectorAll('#companion-activity .team-view__task').length`)).toBe(1)
    await capture(page, "activity-1440")
    await page.setMobileViewport(390, 844)
    await page.navigate(`${url}?scenario=connected-evidence-390&sessionView=board&theme=light&parity=project`)
    await activate(page, '[aria-label="Project"]')
    await until(page, `document.querySelectorAll('dialog .project-member__title').length === 5`)
    await page.evaluate(`document.documentElement.style.fontSize = '125%'`)
    const roster = `Array.from(document.querySelectorAll('dialog .project-member__head'))`
    expect(await page.evaluate(`${roster}.map(row => row.querySelector('.project-badge').textContent)`)).toEqual(["Master", "Member", "Member", "Member", "Member"])
    expect(await page.evaluate(`${roster}.every(row => row.scrollWidth <= row.clientWidth + 1 && row.querySelector('.project-member__title').scrollWidth <= row.clientWidth + 1)`)).toBe(true)
    await page.evaluate(`${roster}[2].scrollIntoView({block:'center'})`)
    await capture(page, "project-390")
    expect(await page.evaluate(`${attempts}.length`)).toBe(0)
  } finally { await page.close() }
}, 60_000)

test("filter and select on Board, return from a historical comparison, revalidate on reconnect and refuse stale evidence", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=board&theme=dark`)
    const filter = el('[aria-label="Filter Board"]')
    await until(page, `!!${el(fail)}`)
    await page.evaluate(`${filter}.value = 'failed'; ${filter}.dispatchEvent(new InputEvent('input', { bubbles:true }))`)
    await until(page, `document.querySelectorAll('.canvas__group').length === 1`)
    await activate(page, '.board-sheet[data-kind="prompt"] [aria-pressed]')
    await activate(page, '.board-sheet[data-kind="shell"] [aria-pressed]')
    await activate(page, '[aria-label="Inspect selected sheets"]')
    await until(page, `document.querySelectorAll('dialog[open] .board-inspection__sheet').length === 2`)
    await page.pressEscape()
    await until(page, `!document.querySelector('dialog')`)
    await page.evaluate(`document.querySelector('.canvas__more').open = true`)
    await activate(page, '.board-zoom [aria-label="Zoom out"]')
    await until(page, `!!document.querySelector('.canvas[data-detail="overview"]')`)
    await until(page, `(() => {
      const wire = document.querySelector('.canvas__wire[data-related] path')?.getBoundingClientRect()
      const prompt = document.querySelector('.board-sheet[data-kind="prompt"]').getBoundingClientRect()
      return !!wire && wire.top >= prompt.top && wire.top <= prompt.bottom
    })()`)
    await activate(page, '.board-zoom__value')
    await activate(page, fail)
    await activate(page, '.evidence-desk [aria-label="Locate in Timeline"]')
    await activate(page, '.evidence-desk [aria-label="Compare prior success"]')
    await activate(page, '.evidence-desk footer button:first-child')
    await until(page, `document.activeElement === ${el(fail)}`)
    expect(await page.evaluate(`${filter}.value`)).toBe("failed")
    expect(await page.evaluate(`document.querySelectorAll('.board-sheet[data-selected]').length`)).toBe(2)
    await activate(page, fail)
    await activate(page, '.evidence-desk [aria-label="Attach reference"]')
    await page.evaluate(`${editor}.value = 'Recheck'; ${editor}.dispatchEvent(new InputEvent('input', { bubbles:true })); window.field = ${editor}; window.heads = remoteOperationReport().operations['session.snapshot']; remoteDisconnect()`)
    await until(page, `remoteOperationReport().operations['session.snapshot'] > window.heads`)
    expect(await page.evaluate(`document.activeElement === window.field && window.field.value === 'Recheck'`)).toBe(true)
    await page.evaluate(`window.remoteReadingTail('epoch')`)
    await until(page, `!!document.querySelector('${refs}[data-stale]')`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    expect(await page.evaluate(`${attempts}.length`)).toBe(0)
    expect(await page.evaluate(`${editor}.value`)).toBe("Recheck")
    await capture(page, "stale")
    await activate(page, `${refs} [aria-label^="Remove "]`)
    expect(await page.evaluate(`document.querySelectorAll('${refs}').length`)).toBe(0)
  } finally { await page.close() }
}, 60_000)

test("progressive data and calculation stay local; expansion preserves controls and relative scroll", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(390, 844)
    await page.setReducedMotion(true)
    await page.navigate(`${url}?scenario=connected-evidence-390&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`)
    await page.evaluate(`responseSnapshot([{ id:'msg_reverse', type:'user', text:'How much time would we save across three builds?', time: {created: Date.now()} }], [], false)`)
    const chart = { v: 1, kind: "chart", id: "times", title: "Bundle duration", text: "Lower is faster.", columns: ["Build", "Seconds"], rows: [["Before", "42"], ["After", "24"]] }
    const calculation = { v: 1, kind: "artifact", id: "batch", title: "Build time saved", text: "Seconds saved × number of builds", columns: ["Stage", "Seconds saved"], rows: [["Bundle", "18"]], operation: "multiply" }
    const delta = (text: string) => page.evaluate(`transcriptDelta(${JSON.stringify(text)})`)
    await delta(["Each build saves 18 seconds. Change the number of builds to compare totals.", "", "```ycoding-ui", JSON.stringify(chart), ""].join("\n"))
    const mark = '.atelier-data__reading'
    await until(page, `!!${el(mark)} && document.body.textContent.includes('Partial UI composition')`)
    await activate(page, mark)
    const offset = `window.point.getBoundingClientRect().top - document.querySelector('.workspace__scroll').getBoundingClientRect().top`
    await page.evaluate(`window.point = ${el(mark)}; window.point.scrollIntoView({block: 'center', behavior: 'instant'})`)
    const settle = `new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`
    const spacing = `document.querySelector('.transcript-activity').getBoundingClientRect().top - window.point.closest('[data-message-id]').getBoundingClientRect().bottom`
    await page.evaluate(settle)
    expect(await page.evaluate(spacing, decodeNumber)).toBeGreaterThanOrEqual(-1)
    const initial = await page.evaluate(offset, decodeNumber)
    await delta([JSON.stringify(calculation), '{"v":2}', "```"].join("\n"))
    await until(page, `!!document.querySelector('[data-component="batch"]')`)
    await page.evaluate(settle)
    expect(await page.evaluate(spacing, decodeNumber)).toBeGreaterThanOrEqual(-1)
    const drift = Math.abs(await page.evaluate(offset, decodeNumber) - initial)
    console.info(`Streamed component: relative displacement ${drift}px`)
    expect(drift).toBeLessThanOrEqual(1)
    expect(await page.evaluate(`window.point === document.activeElement && window.point.getAttribute('aria-pressed') === 'true'`)).toBe(true)
    expect(await page.evaluate(`document.body.textContent.includes('Unsupported UI component')`)).toBe(true)
    expect(await page.evaluate(`[...window.point.closest('[data-message-id]').querySelectorAll('[data-component]')].map(card => card.dataset.component)`)).toEqual(["times", "batch"])
    expect(await page.evaluate(`window.point.closest('[data-message-id]').textContent`)).not.toContain('{"v":2}')
    await page.evaluate(`document.documentElement.style.fontSize = '125%'; const n = document.querySelector('[aria-label="Parameter"]'); n.value = '3'; n.dispatchEvent(new InputEvent('input', { bubbles:true }))`)
    const trigger = '[data-component="batch"] [aria-label="Expand Build time saved"]'
    await page.evaluate(`${el(trigger)}.focus()`)
    const top = `${el(trigger)}.getBoundingClientRect().top - document.querySelector('.workspace__scroll').getBoundingClientRect().top`
    const before = await page.evaluate(top, decodeNumber)
    await activate(page, trigger)
    await until(page, `document.querySelector('dialog[open] output')?.textContent === '54'`)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    await capture(page, "calculation")
    await page.pressEscape()
    await until(page, `!document.querySelector('dialog') && document.activeElement === ${el(trigger)}`)
    const movement = Math.abs(await page.evaluate(top, decodeNumber) - before)
    console.info(`Workspace return: focused trigger, relative displacement ${movement}px`)
    expect(movement).toBeLessThanOrEqual(1)
    expect(await page.evaluate(`${attempts}.length`)).toBe(0)
  } finally { await page.close() }
}, 60_000)
