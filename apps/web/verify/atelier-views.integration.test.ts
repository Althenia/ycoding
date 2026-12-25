import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"

const port = 4538
const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let i = 0; i < 100; i++) { if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break; await Bun.sleep(100) }
  browser = await launchBrowser(chrome, 1440, 900)
}, 240_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const ALT = 1
const until = async (page: Page, expression: string, label: string) => {
  for (let attempt = 0; attempt < 2400; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const open = async (query: string, width = 1440, height = 900) => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  await until(page, `document.querySelector('.conversation-pane') !== null`, "the conversation pane")
  return page
}

const view = `document.querySelector('.conversation-pane')?.dataset.sessionView`
const mounted = `({ canvas: document.querySelectorAll('.canvas').length, timeline: document.querySelectorAll('.timeline-view').length, transcript: document.querySelectorAll('.transcript').length, bars: document.querySelectorAll('.top-bar').length, inertBars: document.querySelectorAll('.top-bar[inert], .top-bar [inert]').length })`

test("Focus prompt text fills its track on phones and wide screens with or without Context", async () => {
  const page = await open("view=chat&acceptedPreview=1&sessionView=focus&details=folded")
  try {
    const prompt = `.transcript-navigation__item[data-spine="prompt"] .transcript-message__bubble-text`
    for (const width of [1440, 390]) {
      await page.setViewport(width, 900)
      for (const expanded of [false, true]) {
        if (expanded) {
          await until(page, `!!document.querySelector('.companion-context-trigger')`, "Context trigger")
          await page.evaluate(`document.querySelector('.companion-context-trigger').click()`)
          await until(page, `!!document.querySelector('#companion-context:not([hidden])')`, "Context panel")
        }
        await until(page, `!!document.querySelector('${prompt}')`, "Focus prompt")
        const gaps = await page.evaluate(`Array.from(document.querySelectorAll('${prompt}'), text => {
          const track = text.closest('.transcript-message').getBoundingClientRect()
          const bubble = text.closest('.transcript-message__bubble')
          const box = bubble.getBoundingClientRect()
          const style = getComputedStyle(bubble)
          const body = text.querySelector('.transcript-md').getBoundingClientRect()
          const innerLeft = box.left + parseFloat(style.borderLeftWidth) + parseFloat(style.paddingLeft)
          const innerRight = box.right - parseFloat(style.borderRightWidth) - parseFloat(style.paddingRight)
          return Math.max(Math.abs(track.right - box.right), Math.abs(body.left - innerLeft), Math.abs(innerRight - body.right))
        })`, decodeArray(decodeNumber))
        expect(gaps.length).toBeGreaterThan(0)
        expect(Math.max(...gaps), `${width}px, Context open: ${expanded}`).toBeLessThanOrEqual(1)
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
        if (expanded) {
          await page.evaluate(`document.querySelector('[aria-label="Close Session companion"], .companion__back').click()`)
          await until(page, `!document.querySelector('#companion-context:not([hidden])')`, "closed Context panel")
        }
      }
    }
  } finally { await page.close() }
}, 240_000)

test("the tab control shows the active view, switches by click and arrow keys, and mounts one view at a time", async () => {
  const page = await open("scenario=atelier-board-1440&sessionView=board&details=folded")
  try {
    await until(page, `document.querySelector('.canvas') !== null`, "the Canvas")
    expect(await page.evaluate(`[...document.querySelectorAll('.atelier-tabs [role="tab"]')].map((tab) => tab.textContent.trim())`, decodeArray(decodeString))).toEqual(["Board", "Focus", "Timeline"])
    expect(await page.evaluate(`document.querySelector('.atelier-tabs').getAttribute('role')`)).toBe("tablist")
    expect(await page.evaluate(`document.querySelector('.atelier-tabs [aria-selected="true"]')?.textContent.trim()`)).toBe("Board")
    expect(await page.evaluate(mounted)).toMatchObject({ canvas: 1, timeline: 0, transcript: 0, bars: 1, inertBars: 0 })
    expect(await page.evaluate(`document.querySelector('.conversation-pane').getAttribute('role') + ':' + document.querySelector('.conversation-pane').getAttribute('aria-labelledby')`)).toBe("tabpanel:atelier-tab-board")
    await page.evaluate(`document.getElementById('atelier-tab-board').focus()`)
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    await until(page, `${view} === 'focus' && document.activeElement?.id === 'atelier-tab-focus'`, "the Focus Sheet by ArrowRight")
    expect(await page.evaluate(mounted)).toMatchObject({ canvas: 0, timeline: 0, bars: 1 })
    expect(await page.evaluate(`document.querySelectorAll('.transcript').length`)).toBe(1)
    await page.pressKey("End", "End", 35)
    await until(page, `${view} === 'timeline' && document.activeElement?.id === 'atelier-tab-timeline'`, "the Timeline by End")
    expect(await page.evaluate(mounted)).toMatchObject({ canvas: 0, timeline: 1, transcript: 0 })
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    await until(page, `${view} === 'board' && document.activeElement?.id === 'atelier-tab-board'`, "wrapping to the Canvas")
    await page.evaluate(`document.getElementById('atelier-tab-timeline').click()`)
    await until(page, `${view} === 'timeline'`, "the Timeline by click")
  } finally { await page.close() }
}, 240_000)

test("global shortcuts switch views from the focused composer without touching the draft", async () => {
  const page = await open("scenario=atelier-board-1440&sessionView=board&details=folded")
  try {
    const composer = `document.querySelector('.composer-resident:not([inert]) .composer__input')`
    await until(page, `${composer} !== null`, "the composer")
    await page.evaluate(`(() => { const field = ${composer}; field.focus(); field.value = 'Keep this draft'; field.setSelectionRange(field.value.length, field.value.length); field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
    await page.pressKey("2", "Digit2", 50, "²", ALT)
    await until(page, `${view} === 'focus'`, "Alt+2")
    await page.pressKey("3", "Digit3", 51, "³", ALT)
    await until(page, `${view} === 'timeline'`, "Alt+3")
    await page.pressKey("]", "BracketRight", 221, "’", ALT)
    await until(page, `${view} === 'board'`, "Alt+] wrapping")
    await page.pressKey("[", "BracketLeft", 219, "”", ALT)
    await until(page, `${view} === 'timeline'`, "Alt+[ wrapping back")
    await page.pressKey("1", "Digit1", 49, "¡", ALT)
    await until(page, `${view} === 'board'`, "Alt+1")
    expect(await page.evaluate(`document.activeElement === ${composer} && ${composer}.value`)).toBe("Keep this draft")
  } finally { await page.close() }
}, 240_000)

test("a view remembers its Session state while it is not mounted", async () => {
  const page = await open("scenario=atelier-showcase-1440&sessionView=board&details=folded")
  try {
    await until(page, `document.querySelector('.canvas .board-zoom') !== null`, "the Canvas zoom control")
    await page.evaluate(`document.querySelector('.board-zoom [aria-label="Zoom out"]').click()`)
    await until(page, `document.querySelector('.board-zoom__value').textContent.trim() === '85%'`, "85% zoom")
    await page.evaluate(`document.getElementById('atelier-tab-focus').click()`)
    await until(page, `${view} === 'focus' && document.querySelector('.canvas') === null`, "an unmounted Canvas")
    await page.evaluate(`document.getElementById('atelier-tab-board').click()`)
    await until(page, `document.querySelector('.board-zoom__value')?.textContent.trim() === '85%'`, "the Canvas zoom restored")
  } finally { await page.close() }
}, 240_000)

for (const width of [390, 1024, 1280, 1440]) {
  test(`at ${width}px the Focus top bar keeps every control apart and inside the bar`, async () => {
    const page = await open("scenario=atelier-showcase-1440&sessionView=focus&details=folded", width, 900)
    try {
      await until(page, `document.querySelector('.atelier-tabs [aria-selected="true"]')?.id === 'atelier-tab-focus'`, "the Focus tab")
      const clashes = await page.evaluate(`(() => {
        const bar = document.querySelector('.top-bar').getBoundingClientRect()
        const parts = [...document.querySelectorAll('.top-bar__brand, .top-bar__switcher, .atelier-tabs__tab, .project-context-toggle, .top-bar__end > *')].filter((node) => node.getBoundingClientRect().width > 0)
        const box = (node) => node.getBoundingClientRect()
        const name = (node) => node.getAttribute('aria-label') ?? node.textContent.trim()
        const outside = parts.filter((node) => box(node).left < bar.left - 0.5 || box(node).right > bar.right + 0.5).map(name)
        const pairs = parts.flatMap((a, i) => parts.slice(i + 1).filter((b) => !a.contains(b) && !b.contains(a) && box(a).left < box(b).right - 0.5 && box(b).left < box(a).right - 0.5 && box(a).top < box(b).bottom - 0.5 && box(b).top < box(a).bottom - 0.5).map((b) => name(a) + ' × ' + name(b)))
        return [...outside.map((entry) => 'outside: ' + entry), ...pairs]
      })()`, decodeArray(decodeString))
      expect(clashes).toEqual([])
    } finally { await page.close() }
  }, 240_000)
}

for (const sessionView of ["board", "focus", "timeline"]) {
  test(`the ${sessionView} composer is one opaque v3 card above the status footer, with content scrolling down to it`, async () => {
    const page = await open(`scenario=atelier-showcase-1440&sessionView=${sessionView}&details=folded`, 1440, 900)
    try {
      await until(page, `document.querySelector('.composer .composer__row') !== null`, "the composer")
      const card = await page.evaluate(`(() => {
        const body = document.querySelector('.composer .composer__body'), style = getComputedStyle(body), box = body.getBoundingClientRect(), footer = document.querySelector('.composer .composer__controls').getBoundingClientRect(), scroll = document.querySelector('.workspace__scroll').getBoundingClientRect()
        const opaque = !/rgba\\(.*, 0\\)|transparent/.test(style.backgroundColor) && style.backdropFilter === 'none'
        const v3CardControls = !body.querySelector('.mini-picker, .session-status, .model-control:not(.composer__actions .model-control), svg:not(.composer-glow svg):not(.composer__actions svg)')
        return { opaque, v3CardControls, aboveFooter: box.bottom <= footer.top + 0.5, footerAtFloor: Math.abs(footer.bottom - innerHeight) <= 1, scrollsToCard: scroll.bottom >= box.top }
      })()`, decodeRecord)
      expect(card).toEqual({ opaque: true, v3CardControls: true, aboveFooter: true, footerAtFloor: true, scrollsToCard: true })
    } finally { await page.close() }
  }, 240_000)
}

test("the Focus folio map ticks each prompt, dots its events, marks the waiting unit, and jumps on click", async () => {
  const page = await open("scenario=atelier-showcase-1440&sessionView=focus&details=folded", 1440, 900)
  try {
    await until(page, `document.querySelectorAll('.transcript-navigation__tick').length > 0`, "the folio map")
    const map = await page.evaluate(`[...document.querySelectorAll('.transcript-navigation__tick')].map((tick) => tick.querySelector('.transcript-navigation__tick-mark')?.textContent + ' ' + (tick.querySelector('.transcript-navigation__tick-title')?.textContent ?? ''))`, decodeArray(decodeString))
    expect(map.every((row) => row.startsWith(" ") && row.trim().length > 0), "each prompt is an unnumbered, titled row").toBe(true)
    expect(await page.evaluate(`(() => { const probe = document.createElement('span'); probe.style.color = 'var(--yc-warning-ink)'; document.body.append(probe); const attention = getComputedStyle(probe).color; probe.remove(); return document.querySelector('.request') !== null && document.querySelector('.transcript-navigation[data-waiting]') !== null && getComputedStyle([...document.querySelectorAll('.transcript-navigation__tick')].at(-1)).color === attention })()`), "the waiting unit's row turns amber while its decision is open").toBe(true)
    expect(await page.evaluate(`document.querySelector('.unit-details__toggle')`)).toBeNull()
    const gap = await page.evaluate(`(() => { const prompt = document.querySelector('.transcript-navigation__item[data-spine="prompt"]'); const next = prompt.nextElementSibling; const last = Math.max(...[...prompt.querySelectorAll('.transcript-message *')].filter((node) => node.getBoundingClientRect().height > 0).map((node) => node.getBoundingClientRect().bottom)); const first = next.querySelector('.transcript-message, .request, .transcript-tool'); return first.getBoundingClientRect().top - last })()`, decodeNumber)
    expect(gap, "The first response row sits cleanly under its prompt").toBeGreaterThanOrEqual(0)
    expect(gap, "The first response row sits cleanly under its prompt").toBeLessThanOrEqual(48)
    expect(await page.evaluate(`[...document.querySelectorAll('.transcript-tool__duration')].every((bar) => bar.getBoundingClientRect().height === 1 && bar.getBoundingClientRect().width <= bar.closest('.transcript-tool').getBoundingClientRect().width)`), "duration hairlines stay inside their tool row").toBe(true)
    await page.evaluate(`document.querySelector('.transcript-navigation__tick').click()`)
    await until(page, `document.querySelector('.transcript-navigation__tick').classList.contains('transcript-navigation__tick--visible')`, "the first prompt in view")
  } finally { await page.close() }
}, 240_000)

test("the Timeline forks a lane per subagent, merges the finished one, and a card opens Focus at its event", async () => {
  const page = await open("scenario=atelier-showcase-1440&sessionView=timeline&details=folded", 1440, 900)
  try {
    await until(page, `document.querySelector('.swimlanes__card') !== null`, "the swimlanes")
    const lanes = await page.evaluate(`[...document.querySelectorAll('.swimlanes__lane')].map((lane) => lane.dataset.lane + ':' + lane.dataset.state)`, decodeArray(decodeString))
    expect(lanes).toEqual(["root:running", "child:running", "child:done"])
    const kinds = await page.evaluate(`[...document.querySelectorAll('.swimlanes__card')].map((card) => card.dataset.kind)`, decodeArray(decodeString))
    expect(kinds.filter((kind) => kind === "fork")).toHaveLength(2)
    expect(kinds.filter((kind) => kind === "merge")).toHaveLength(1)
    const tool = `.swimlanes__card[data-sheet-id="event:shell:msg_board_audit_shell"]`
    expect(await page.evaluate(`document.querySelector('${tool} .swimlanes__title')?.textContent`)).toBe("Run tests")
    expect(await page.evaluate(`document.querySelector('${tool} .swimlanes__summary')?.textContent`)).toMatch(/^Tool \d+ · Shell · .*exit 0$/)
    expect(await page.evaluate(`(() => { const rows = [...document.querySelectorAll('.swimlanes__row')]; const last = rows.at(-1); return last.dataset.kind === 'gate' && last.classList.contains('swimlanes__row--gate') && last.querySelectorAll('.request [data-decision-key]').length > 0 && document.querySelectorAll('#pending-requests .request').length === 0 })()`), "the gate row opens into its decision card").toBe(true)
    const gateAlign = await page.evaluate(`(() => { const diamond = document.querySelector('.swimlanes__gate').getBoundingClientRect(), kicker = document.querySelector('.swimlanes__row--gate .request__header').getBoundingClientRect(); return Math.abs((diamond.top + diamond.bottom) / 2 - (kicker.top + kicker.bottom) / 2) })()`, decodeNumber)
    expect(gateAlign, "the gate diamond sits level with the decision kicker").toBeLessThanOrEqual(4)
    await page.evaluate(`(() => { const scroll = document.querySelector('.workspace__scroll'); scroll.scrollTop = scroll.scrollHeight })()`)
    await Bun.sleep(200)
    const clearance = await page.evaluate(`(() => { const card = document.querySelector('.swimlanes__row--gate .request').getBoundingClientRect(), composer = document.querySelector('.composer-resident .composer__row').getBoundingClientRect(); return composer.top - card.bottom })()`, decodeNumber)
    expect(clearance, "the floating composer leaves room to scroll the whole decision card into view").toBeGreaterThanOrEqual(0)
    expect(await page.evaluate(`document.querySelector('.timeline-view').hasAttribute('data-live') && document.getAnimations().some((animation) => animation.effect?.target?.closest?.('.timeline-view'))`)).toBe(true)
    await page.evaluate(`document.querySelector('${tool}').click()`)
    await until(page, `${view} === 'focus'`, "the Focus Sheet")
    await until(page, `document.querySelector('.transcript [data-message-id="msg_board_audit_shell"]') !== null`, "the clicked event's row")
    expect(await page.evaluate(`document.querySelectorAll('.timeline-view').length === 0 && !document.getAnimations().some((animation) => animation.effect?.target?.closest?.('.swimlanes'))`)).toBe(true)
  } finally { await page.close() }
}, 240_000)

test("a long running Timeline holds the reader’s place through streamed updates without growing its own height", async () => {
  const page = await open("view=chat&transcriptProbe=1&sessionView=timeline&details=folded", 1280, 700)
  try {
    const scroller = `document.querySelector('.workspace__scroll')`
    await until(page, `document.querySelectorAll('.swimlanes__row[data-kind="prompt"]').length === 12 && ${scroller}.scrollTop > 600`, "the running tail")
    await page.wheel(650, 300, 0, -550)
    await until(page, `!!document.querySelector('.timeline-view .canvas__newest')`, "reader away from the tail")
    const geometry = `(() => { const s = ${scroller}; return [s.scrollTop, s.scrollHeight, document.querySelectorAll('.swimlanes__row').length] })()`
    const before = await page.evaluate(geometry, decodeArray(decodeNumber))
    await page.evaluate(`(async () => {
      const row = document.querySelector('.swimlanes__row')
      for (let i = 0; i < 20; i++) {
        window.transcriptDelta(' update')
        await new Promise(requestAnimationFrame)
      }
      if (!row.isConnected) throw new Error('The first prompt was remounted')
    })()`)
    expect(await page.evaluate(geometry, decodeArray(decodeNumber))).toEqual(before)
  } finally { await page.close() }
}, 240_000)

test("an idle Timeline runs no loops", async () => {
  const page = await open("scenario=conversation-tool-terminal-output-1440&sessionView=timeline&details=folded", 1440, 900)
  try {
    await until(page, `document.querySelector('.swimlanes, .timeline-view__empty') !== null`, "the Timeline")
    expect(await page.evaluate(`document.querySelector('.timeline-view').hasAttribute('data-live') || document.getAnimations().some((animation) => animation.effect?.getComputedTiming().iterations === Infinity && animation.effect?.target?.closest?.('.timeline-view'))`)).toBe(false)
  } finally { await page.close() }
}, 240_000)

test("empty selected Session keeps real work in Board and Timeline beside the draft without inventing events", async () => {
  const page = await open("view=chat&team=two&sessionView=focus&theme=dark")
  try {
    await page.setReducedMotion(true)
    await page.evaluate(`responseSnapshot([], [], false)`)
    await until(page, `!!document.querySelector('.session-overview .focus-scenery')`, "empty Session summary")
    await until(page, `!!document.querySelector('.session-overview .landing-task-row[data-task-id="ses_child"][data-session-id="ses_child"][data-group="Subagent"] .landing-task-hit')`, "active owner")
    const owner = await page.evaluate(`document.querySelector('.session-overview .landing-task-row[data-task-id="ses_child"][data-session-id="ses_child"] .landing-task-hit strong').textContent`, decodeString)
    const composer = `document.querySelector('.composer-resident:not([inert]) .composer__input')`
    await page.evaluate(`(() => { const input = ${composer}; input.focus(); input.value = 'Keep the empty Session draft'; input.setSelectionRange(5, 8); input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
    for (const [number, tab] of [[1, "board"], [3, "timeline"], [2, "focus"]] as const) {
      await page.pressKey(String(number), `Digit${number}`, 48 + number, "", ALT)
      await until(page, `${view} === '${tab}'`, tab)
      expect(await page.evaluate(`document.activeElement === ${composer} && ${composer}.value`)).toBe("Keep the empty Session draft")
      expect(await page.evaluate(`[${composer}.selectionStart, ${composer}.selectionEnd]`)).toEqual([5, 8])
      expect(await page.evaluate(`document.querySelector('.session-overview .landing-task-row[data-task-id="ses_child"][data-session-id="ses_child"] .landing-task-hit strong')?.textContent`)).toBe(owner)
      expect(await page.evaluate(`document.querySelectorAll('.session-overview .focus-scenery').length`)).toBe(1)
      if (tab === "board") {
        expect(await page.evaluate(`[...document.querySelectorAll('.landing-view-empty__lanes > li > h4')].map(item => item.textContent)`)).toEqual(["Conversation", "Working result", "Saved"])
        expect(await page.evaluate(`document.querySelector('.landing-view-empty__lanes > li:nth-child(2) .focus-scenery') !== null`)).toBe(true)
      }
      if (tab === "timeline") {
        expect(await page.evaluate(`document.querySelector('.landing-view-empty__head').textContent`)).toContain("Your first message will start this timeline.")
        expect(await page.evaluate(`document.querySelectorAll('.swimlanes__card').length`)).toBe(0)
        expect(await page.evaluate(`document.querySelectorAll('.timeline-view .canvas__newest, .timeline-view__head button, .timeline-history button').length`)).toBe(0)
      }
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    }
    await page.evaluate(`document.querySelector('.session-overview .landing-task-row[data-task-id="ses_child"][data-session-id="ses_child"] .landing-task-hit').click()`)
    await until(page, `new URLSearchParams(location.search).get('session_id') === 'ses_child'`, "open active Session")
    expect(await page.evaluate(`window.requestLog.filter(row => row.operation === 'session.prompt').length`)).toBe(0)
  } finally { await page.close() }
}, 240_000)
