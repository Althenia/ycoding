import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeBoolean, decodeNumber, decodeString, launchBrowser, type Page } from "./cdp"

const port = 4537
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

const until = async (page: Page, expression: string, label: string, timeout = 20_000) => {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const open = async (query: string, width = 1440, height = 900) => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  await until(page, `document.querySelector('.conversation-pane') !== null`, "the conversation pane", 42_000)
  return page
}

const closeCompanion = async (page: Page) => {
  await page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))).then(() => Promise.allSettled(document.getAnimations().filter(a => a.effect.getTiming().iterations === 1).map(a => a.finished))).then(() => true)`)
  await page.evaluate(`document.querySelector('#session-companion-panel .reader-panel__grip').focus({ preventScroll: true }); true`)
  await until(page, `!!document.querySelector('.owned-tooltip')`, "panel grip tooltip")
  await page.pressEscape()
  expect(await page.evaluate(`!document.querySelector('.owned-tooltip') && !!document.querySelector('#session-companion-panel:not([inert])')`)).toBe(true)
  await page.pressEscape()
  await until(page, `document.querySelector('#session-companion-panel') === null`, "companion dismissed")
  expect(await page.evaluate(`remoteMutationReport().some(entry => entry.operation === 'session.interrupt')`)).toBe(false)
}

const openWorkflow = async (page: Page) => {
  await until(page, `document.querySelector('[data-action="board-workflow"]') !== null`, "the Workflow control")
  await page.evaluate(`document.querySelector('[data-action="board-workflow"]').click(); true`)
}

const scrollWorkflowStart = async (page: Page) => {
  await until(page, `document.querySelector('#board-workflow') !== null`, "the retained workflow")
  await page.evaluate(`(() => { const scroller = document.querySelector('.workspace__scroll'); const flow = document.querySelector('#board-workflow'); scroller.scrollTop += flow.getBoundingClientRect().top - scroller.getBoundingClientRect().top; window.dispatchEvent(new Event('resize')); return true })()`)
}

test("the Canvas lays the unit out as role lanes, opens the Focus Sheet at its prompt and returns on Escape", async () => {
  const page = await open("scenario=atelier-board-1440&sessionView=board&details=folded&theme=light")
  try {
    await until(page, `document.querySelector('.canvas .board-sheet[data-kind="prompt"]') !== null`, "canvas sheets")
    expect(await page.evaluate(`document.querySelector('.atelier-tabs [aria-selected="true"]')?.textContent.trim()`)).toBe("Board")
    expect(await page.evaluate(`[...document.querySelectorAll('.atelier-tabs [role="tab"]')].map((radio) => radio.textContent.trim())`, decodeArray(decodeString))).toEqual(["Board", "Focus", "Timeline"])
    expect(await page.evaluate(`document.querySelector('.conversation-pane').dataset.sessionView`)).toBe("board")
    expect(await page.evaluate(`(() => { const lanes = [...document.querySelectorAll('.canvas__group[data-latest] .canvas__lane')].map((lane) => lane.getBoundingClientRect().left); return lanes.length >= 2 && lanes.every((left, index) => index === 0 || left > lanes[index - 1]) })()`)).toBe(true)
    const prompt = await page.evaluate(`document.querySelector('.canvas .board-sheet[data-kind="prompt"]').dataset.sheetId`)
    const agent = await page.evaluate(`(() => { const sheet = document.querySelector('.canvas .board-sheet[data-kind="agent"]'); sheet.focus(); return sheet.dataset.sheetId })()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'focus'`, "the Focus Sheet")
    const unitID = String(prompt).replace(/^prompt:/, "")
    await until(page, `(() => { const row = document.querySelector('.transcript [data-message-id="${unitID}"]'); if (!row) return false; const box = row.getBoundingClientRect(); return box.top >= 0 && box.top < innerHeight })()`, "the unit prompt in view")
    await closeCompanion(page)
    await page.pressEscape()
    await until(page, `document.querySelector('.decision-dock__collapsed') !== null`, "the pending decision folded first")
    expect(await page.evaluate(`document.querySelector('.conversation-pane').dataset.sessionView`)).toBe("focus")
    await page.pressEscape()
    await until(page, `remoteMutationReport().filter(entry => entry.operation === 'session.interrupt').length === 1`, "the running step interrupted before leaving")
    await until(page, `document.querySelector('.composer-resident [aria-label="Send prompt"]') !== null`, "the interrupted step settled")
    expect(await page.evaluate(`document.querySelector('.conversation-pane').dataset.sessionView`)).toBe("focus")
    await page.pressEscape()
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'board'`, "the Canvas again")
    await until(page, `document.activeElement?.closest('.canvas') !== null && document.activeElement?.dataset.sheetId === ${JSON.stringify(agent)}`, "focus back on the agent sheet")
  } finally { await page.close() }
}, 60_000)

test("the Canvas shows real prompt media and previews recorded patch lines", async () => {
  const page = await open("scenario=atelier-showcase-1440&sessionView=board&details=folded&theme=light")
  try {
    await closeCompanion(page)
    await openWorkflow(page)
    await until(page, `Boolean(document.querySelector('.canvas [data-kind="prompt"] img')?.naturalWidth)`, "the managed image")
    await until(page, `document.querySelectorAll('.canvas__group[data-latest] .canvas__lane').length === 4`, "all four lanes")
    expect(await page.evaluate(`document.querySelector('.canvas__more').open`)).toBe(false)
    await page.evaluate(`document.querySelector('.canvas__more summary').click()`)
    await until(page, `(() => { const zoom = document.querySelector('.board-zoom')?.getBoundingClientRect(); const map = document.querySelector('.minimap')?.getBoundingClientRect(); const more = document.querySelector('.canvas__more')?.getBoundingClientRect(); return zoom && map && more && [zoom, map].every(box => box.height > 0 && box.top >= more.top && box.bottom <= more.bottom && box.left >= more.left && box.right <= more.right) && (zoom.left >= map.right || zoom.right <= map.left || zoom.top >= map.bottom) })()`, "the minimap and zoom control side by side under More")
    await page.evaluate(`document.querySelector('.canvas__more summary').click()`)
    const patch = await page.evaluate(`document.querySelector('.canvas [data-kind="diff"] .board-sheet__patch')?.textContent ?? ''`)
    expect(patch).toContain("@@")
    expect(patch).toContain("self.backoff.next()")
    expect(patch).toContain(".min(MAX_DELAY)")
  } finally { await page.close() }
}, 60_000)

test("working Board borders and incoming wires animate in place, while settled work stays still", async () => {
  const page = await open("scenario=atelier-board-1440&sessionView=board&details=folded&theme=light&gates=none")
  try {
    await until(page, `document.querySelector('[data-sheet-id="subagent:ses_audit_moq"][data-status="running"]') !== null && document.querySelector('[data-sheet-id="subagent:ses_audit_ws"][data-status="completed"]') !== null && document.querySelector('.canvas__wire[data-to="subagent:ses_audit_ws"]') !== null && !document.querySelector('.canvas[data-entering]')`, "the resident agents and measured dependency wires")
    const marks = `(() => {
      return ['agent:msg_board_audit', 'subagent:ses_audit_moq', 'subagent:ses_audit_ws'].map((id) => {
        const sheet = document.querySelector('[data-sheet-id="' + id + '"]')
        const wire = document.querySelector('.canvas__wire[data-to="' + id + '"] .canvas__wire-path')
        const edge = getComputedStyle(sheet, '::after')
        return { ring: edge.content !== 'none' && edge.boxShadow !== 'none', glow: edge.animationName, flow: getComputedStyle(wire).animationName }
      })
    })()`
    expect(await page.evaluate(marks)).toEqual([
      { ring: true, glow: "board-working-glow", flow: "wire-flow" },
      { ring: true, glow: "board-working-glow", flow: "wire-flow" },
      { ring: false, glow: "none", flow: "none" },
    ])
    expect(await page.evaluate(`(() => {
      const sheet = document.querySelector('[data-sheet-id="agent:msg_board_audit"]')
      const path = document.querySelector('.canvas__wire[data-to="agent:msg_board_audit"] .canvas__wire-path')
      if (getComputedStyle(path.parentElement).display === 'none') return false
      const flow = path.getAnimations().find((animation) => animation.animationName === 'wire-flow')
      const glow = sheet.getAnimations({ subtree: true }).find((animation) => animation.animationName === 'board-working-glow')
      flow.pause()
      glow.pause()
      const at = (fraction) => {
        flow.currentTime = flow.effect.getTiming().duration * fraction
        glow.currentTime = glow.effect.getTiming().duration * fraction
        const rect = sheet.getBoundingClientRect()
        return { dash: parseFloat(getComputedStyle(path).strokeDashoffset), opacity: getComputedStyle(sheet, '::after').opacity, rect: [rect.x, rect.y, rect.width, rect.height].join(',') }
      }
      const early = at(.1), later = at(.5)
      flow.play()
      glow.play()
      return later.dash < early.dash && later.opacity !== early.opacity && later.rect === early.rect
    })()`, decodeBoolean)).toBe(true)
    const still = [{ ring: true, glow: "none", flow: "none" }, { ring: true, glow: "none", flow: "none" }, { ring: false, glow: "none", flow: "none" }]
    await page.evaluate(`document.documentElement.dataset.animations = 'off'`)
    expect(await page.evaluate(marks)).toEqual(still)
    await page.evaluate(`delete document.documentElement.dataset.animations`)
    await page.setReducedMotion(true)
    expect(await page.evaluate(marks)).toEqual(still)
  } finally { await page.close() }
}, 60_000)

test("arrow keys move sheet to sheet across lanes and Canvas keys leave text fields alone", async () => {
  const page = await open("sessionView=board&details=folded")
  try {
    await until(page, `document.querySelectorAll('.canvas .board-sheet').length >= 2`, "canvas sheets")
    await page.evaluate(`document.querySelector('.canvas .board-sheet[data-kind="prompt"]').focus()`)
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    expect(await page.evaluate(`document.activeElement?.dataset.kind`)).toBe("agent")
    await page.pressKey("ArrowLeft", "ArrowLeft", 37)
    expect(await page.evaluate(`document.activeElement?.dataset.kind`)).toBe("prompt")
    await page.evaluate(`document.querySelector('.composer textarea').focus()`)
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    expect(await page.evaluate(`document.activeElement?.matches('.composer textarea')`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.conversation-pane').dataset.sessionView`)).toBe("board")
  } finally { await page.close() }
}, 60_000)

test("a pending request renders once as a terracotta gate sheet whose keys act only while it has focus", async () => {
  const page = await open("scenario=permission-guardrail-form-requests-1440&sessionView=board&details=folded")
  try {
    await until(page, `document.querySelector('.board-sheet[data-kind="gate"] .request') !== null`, "the gate sheet")
    expect(await page.evaluate(`document.querySelectorAll('.board-sheet[data-kind="gate"]').length`, decodeNumber)).toBeGreaterThan(1)
    expect(await page.evaluate(`[...document.querySelectorAll('.board-sheet[data-kind="gate"]')].every((gate) => gate.querySelectorAll('.request').length === 1)`)).toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('.request').length === document.querySelectorAll('.board-sheet[data-kind="gate"]').length`)).toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('#pending-requests .request').length`)).toBe(0)
    expect(await page.evaluate(`[...document.querySelectorAll('.canvas__wire')].map((wire) => wire.dataset.tone)`)).toContain("pending")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.board-sheet[data-kind="gate"]')).borderTopWidth`)).toBe("2px")
    const before = await page.evaluate(`window.remoteDeviceRequests.filter((request) => /permission\\.reply|guardrail\\.reply/.test(request.operation)).length`)
    await page.evaluate(`document.body.focus()`)
    await page.pressKey("n", "KeyN", 78, "n")
    expect(await page.evaluate(`window.remoteDeviceRequests.filter((request) => /permission\\.reply|guardrail\\.reply/.test(request.operation)).length`)).toBe(before)
    await page.evaluate(`document.querySelector('.board-sheet[data-kind="gate"]').focus()`)
    await page.pressKey("n", "KeyN", 78, "n")
    await until(page, `window.remoteDeviceRequests.filter((request) => /permission\\.reply|guardrail\\.reply/.test(request.operation)).length > ${Number(before)}`, "a typed reply")
    await page.evaluate(`[...document.querySelectorAll('.atelier-tabs [role="tab"]')].find((radio) => radio.textContent.trim() === 'Focus').click()`)
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'focus'`, "the Focus Sheet")
    expect(await page.evaluate(`document.querySelectorAll('.board-sheet[data-kind="gate"]').length`)).toBe(0)
  } finally { await page.close() }
}, 60_000)

test("Focus displays recorded steps without either Details switch", async () => {
  const page = await open("scenario=reading-room-1440&sessionView=focus")
  try {
    expect(await page.evaluate(`document.querySelector('.transcript') !== null`)).toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('.unit-details__toggle, .session-details-toggle').length`)).toBe(0)
    expect(await page.evaluate(`document.querySelectorAll('.transcript .transcript-tool, .transcript .transcript-reasoning').length`)).toBeGreaterThan(0)
    await page.evaluate(`document.querySelector('#atelier-tab-board').click()`)
    const attempt = `document.querySelector('.board-sheet__terminal [data-attempt="tool:call_sort_tests"]')`
    await until(page, `!!${attempt}?.querySelector('code')`, "recorded sort test preview")
    expect(await page.evaluate(`${attempt}.querySelector('code').textContent`)).toBe("bun test")
    expect(await page.evaluate(`${attempt}.getAttribute('aria-label')`)).toContain("bun test · Done · exit 0")
    expect(await page.evaluate(`${attempt}.outerHTML`)).not.toMatch(/sort\.test\.ts|selection\.test\.ts/)
    expect(await page.evaluate(`getComputedStyle(${attempt}.querySelector('code')).whiteSpace`)).toBe("pre-wrap")
  } finally { await page.close() }
}, 60_000)

for (const [width, height, columns, dependencies] of [[1440, 900, 4, true], [1024, 800, 2, false], [390, 844, 1, false]] as const) {
  test(`${width}px: each Board unit reflows into at most ${columns} column${columns === 1 ? "" : "s"}, ${dependencies ? "draws" : "hides"} dependency wires and keeps its chronological connectors`, async () => {
    const page = await open(`scenario=atelier-board-1440&sessionView=board&details=folded&theme=light`, width, height)
    try {
      await until(page, `document.querySelectorAll('.canvas__group').length === 3 && document.querySelectorAll('.canvas__wire[data-tone="chronology"]').length === 2`, "every unit and its connectors")
      const lefts = Number(await page.evaluate(`new Set([...document.querySelectorAll('.canvas__lane .board-sheet')].map((sheet) => Math.round(sheet.getBoundingClientRect().left))).size`))
      const laneKinds = Number(await page.evaluate(`new Set([...document.querySelectorAll('.canvas__lane')].map((lane) => lane.dataset.lane)).size`))
      expect(lefts).toBe(Math.min(columns, laneKinds))
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      expect(await page.evaluate(`[...document.querySelectorAll('.canvas__wire[data-tone="chronology"]')].every((wire) => getComputedStyle(wire).display !== 'none' && wire.querySelector('.canvas__wire-path').getAttribute('d')?.startsWith('M'))`)).toBe(true)
      expect(await page.evaluate(`[...document.querySelectorAll('.canvas__wire:not([data-tone="chronology"])')].some((wire) => getComputedStyle(wire).display !== 'none')`)).toBe(dependencies)
      if (dependencies) expect(await page.evaluate(`[...document.querySelectorAll('.canvas__wire')].map((wire) => wire.dataset.from + '>' + wire.dataset.to).some((link) => /^prompt:.*>agent:/.test(link))`)).toBe(true)
    } finally { await page.close() }
  }, 60_000)
}

test("the Board stacks every resident unit with no pager, opens on the newest and renders its gate once", async () => {
  const page = await open("scenario=atelier-board-1440&sessionView=board&details=folded&theme=light")
  try {
    await until(page, `document.querySelectorAll('.canvas__group').length === 3`, "every resident unit")
    expect(await page.evaluate(`document.querySelector('.canvas__pager, .canvas__position, [aria-label="Previous prompt"]') === null`)).toBe(true)
    expect(await page.evaluate(`[...document.querySelectorAll('.canvas__group')].map((group) => group.querySelector('.board-sheet[data-kind="prompt"] .sheet__title').textContent)`, decodeArray(decodeString))).toEqual([
      expect.stringMatching(/Trace how the relay/), expect.stringMatching(/Cap the backoff/), expect.stringMatching(/Check the other transports/),
    ])
    expect(await page.evaluate(`document.querySelectorAll('.board-sheet[data-kind="gate"]').length === document.querySelectorAll('.canvas__group[data-latest] .board-sheet[data-kind="gate"]').length`)).toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('.session-board__lane').length`)).toBe(3)
    expect(await page.evaluate(`document.querySelector('.workspace__scroll').scrollTop`)).toBe(0)
    await openWorkflow(page)
    await until(page, `(() => { const scroll = document.querySelector('.workspace__scroll').getBoundingClientRect(); const newest = document.querySelector('.canvas__group[data-latest]').getBoundingClientRect(); const root = document.querySelector('.workspace__scroll'); return newest.top >= scroll.top - 1 && newest.top < scroll.bottom - 200 && (newest.top < scroll.top + 120 || root.scrollTop >= root.scrollHeight - root.clientHeight - 1) })()`, "the newest unit at the top of the view, or as high as the desk scrolls")
    await until(page, `document.querySelector('.canvas__newest') === null`, "Newest prompt button cleared")
  } finally { await page.close() }
}, 60_000)

test("live updates keep every Board sheet mounted and the reader's place, and Newest prompt returns to the newest unit", async () => {
  const page = await open("scenario=atelier-showcase-1440&sessionView=board&details=folded&theme=light&promptImages=wide")
  try {
    await openWorkflow(page)
    await until(page, `document.querySelectorAll('.canvas__group[data-latest] .board-sheet__images img').length === 2 && [...document.querySelectorAll('.canvas__group[data-latest] .board-sheet__images img')].every((image) => image.complete && image.naturalWidth > 0)`, "both prompt images")
    expect(await page.evaluate(`[...document.querySelectorAll('.canvas__group[data-latest] .board-sheet__images img')].map((image) => { const box = image.getBoundingClientRect(); return Math.abs(box.width / box.height - image.naturalWidth / image.naturalHeight) < 0.2 && box.width > 0 })`, decodeArray(decodeBoolean))).toEqual([true, true])
    expect(await page.evaluate(`(() => { const sheet = document.querySelector('.canvas__group[data-latest] .board-sheet[data-kind="prompt"]').getBoundingClientRect(); const meta = document.querySelector('.canvas__group[data-latest] .board-sheet[data-kind="prompt"] .board-sheet__meta').getBoundingClientRect(); return meta.height > 0 && meta.bottom <= sheet.bottom })()`)).toBe(true)
    await page.wheel(700, 400, 0, -4000)
    await until(page, `document.querySelector('.workspace__scroll').scrollTop === 0 && document.querySelector('.canvas__newest') !== null`, "the oldest unit in view with a way back")
    await page.evaluate(`(() => { document.querySelectorAll('.canvas .board-sheet, .canvas img').forEach((node) => { node.dataset.probe = '1' }); window.boardTop = document.querySelector('.session-board__lanes').getBoundingClientRect().top; window.boardRemoved = 0; new MutationObserver((records) => records.forEach((record) => record.removedNodes.forEach((node) => { if (node.nodeType === 1 && (node.matches('.board-sheet, img') || node.querySelector('.board-sheet, img'))) window.boardRemoved++ }))).observe(document.querySelector('.canvas'), { childList: true, subtree: true }); return true })()`)
    await page.evaluate(`(() => { const sid = new URLSearchParams(location.search).get('session_id'); let seq = 900000; window.remoteEmit({ type: 'session.step.started', durable: { aggregateID: sid, seq: seq++, version: 1 }, data: { assistantMessageID: 'probe_live', agent: 'god', model: { providerID: 'openai', id: 'gpt-6' } } }); window.remoteEmit({ type: 'session.text.started', durable: { aggregateID: sid, seq: seq++, version: 1 }, data: { assistantMessageID: 'probe_live', ordinal: 0 } }); for (let i = 0; i < 10; i++) window.remoteEmit({ type: 'session.text.delta', data: { assistantMessageID: 'probe_live', ordinal: 0, delta: 'token ' + i + ' ' } }); return true })()`)
    await Bun.sleep(400)
    expect(await page.evaluate(`window.boardRemoved`)).toBe(0)
    expect(await page.evaluate(`[...document.querySelectorAll('.canvas .board-sheet, .canvas__group img')].every((node) => node.dataset.probe === '1')`)).toBe(true)
    expect(await page.evaluate(`Math.abs(document.querySelector('.session-board__lanes').getBoundingClientRect().top - window.boardTop) <= 1`)).toBe(true)
    await page.evaluate(`document.querySelector('.canvas__newest').click()`)
    await until(page, `(() => { const scroll = document.querySelector('.workspace__scroll').getBoundingClientRect(); const newest = document.querySelector('.canvas__group[data-latest]').getBoundingClientRect(); return newest.top < scroll.bottom && newest.bottom > scroll.top && document.querySelector('.canvas__newest') === null })()`, "the newest unit again")
  } finally { await page.close() }
}, 60_000)

test("the Timeline links all resident prompts on one vertical thread, follows newest and opens the continuous Focus chat", async () => {
  const page = await open("scenario=atelier-board-1440&sessionView=timeline&details=folded&theme=light&promptImages=wide", 1440, 640)
  try {
    await until(page, `document.querySelector('.timeline-view .swimlanes__card') !== null`, "the swimlanes")
    const prompts = '.swimlanes__card[data-kind="prompt"]'
    expect(await page.evaluate(`[...document.querySelectorAll('${prompts} .swimlanes__title')].map(title => title.textContent)`, decodeArray(decodeString))).toEqual([
      expect.stringMatching(/Trace how the relay/), expect.stringMatching(/Cap the backoff/), expect.stringMatching(/Check the other transports/),
    ])
    expect(await page.evaluate(`document.querySelector('.river, .canvas') === null && document.querySelectorAll('.swimlanes__lane[data-lane="root"]').length === 1`)).toBe(true)
    await until(page, `document.querySelectorAll('.swimlanes__row[data-kind="prompt"] img').length === 2 && [...document.querySelectorAll('.swimlanes__row img')].every(img => img.naturalWidth > 0)`, "the prompt screenshots")
    const bottom = `(() => { const s = document.querySelector('.workspace__scroll'); return s.scrollTop > 0 && s.scrollHeight - s.clientHeight - s.scrollTop <= 1 })()`
    await until(page, bottom, "latest event in reach")
    await page.wheel(700, 340, 0, -4000)
    await until(page, `!!document.querySelector('.timeline-view .canvas__newest')`, "return to newest")
    await page.evaluate(`document.querySelector('.timeline-view .canvas__newest').click()`)
    await until(page, bottom, "following the newest event again")
    await page.evaluate(`document.querySelector('${prompts}').click()`)
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'focus' && document.querySelectorAll('.transcript-navigation__tick').length === 3 && document.querySelector('.transcript-navigation__tick')?.getAttribute('aria-current') === 'location'`, "all prompts in one Focus transcript")
    expect(await page.evaluate(`document.querySelectorAll('.transcript').length`)).toBe(1)
  } finally { await page.close() }
}, 60_000)

test("without a stored choice a phone opens Focus", async () => {
  const page = await open("scenario=conversation-workspace-390&sessionView=keep&details=folded", 390, 844)
  try {
    await page.evaluate(`localStorage.removeItem('ycoding.remote.view')`)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-390&sessionView=keep&details=folded`)
    await until(page, `document.querySelector('.conversation-pane') !== null`, "the conversation pane")
    expect(await page.evaluate(`document.querySelector('.conversation-pane').dataset.sessionView`)).toBe("focus")
  } finally { await page.close() }
}, 60_000)

const gateActions = `[...document.querySelectorAll('.board-sheet[data-kind="gate"] button')]`
const allActionsHittable = `(() => { const buttons = ${gateActions}; return buttons.length >= 2 && buttons.every((button) => { const box = button.getBoundingClientRect(); const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2); return box.width > 0 && hit !== null && button.contains(hit) }) })()`
const center = async (page: Page, selector: string) => page.evaluate(`(() => { const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return [box.left + box.width / 2, box.top + box.height / 2] })()`, decodeArray(decodeNumber))
const click = async (page: Page, point: readonly number[]) => {
  await page.mouse("mouseMoved", point[0]!, point[1]!)
  await page.mouse("mousePressed", point[0]!, point[1]!)
  await page.mouse("mouseReleased", point[0]!, point[1]!)
}

for (const [width, height] of [[1440, 440], [390, 844]] as const) {
  test(`${width}px: an offscreen pending decision shows Needs you, which brings every action into reach and keeps the composer draft`, async () => {
    const page = await open(`scenario=atelier-board-${width}&sessionView=board&details=folded&theme=light`, width, height)
    try {
      await until(page, `document.querySelector('.board-sheet[data-kind="gate"] .request') !== null`, "the gate sheet")
      await scrollWorkflowStart(page)
      await until(page, `document.querySelector('.needs-you') !== null`, "the Needs you control")
      expect(await page.evaluate(`document.querySelectorAll('.board-sheet[data-kind="gate"]').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelectorAll('#pending-requests .request').length`)).toBe(0)
      expect(await page.evaluate(allActionsHittable)).toBe(false)
      const pill = await center(page, ".needs-you")
      expect(await page.evaluate(`document.elementFromPoint(${pill[0]}, ${pill[1]})?.closest('.needs-you') !== null`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.needs-you').getAttribute('aria-label')`)).toMatch(/^Decision pending: .+\. Jump to it$/)

      await page.evaluate(`document.querySelector('.composer textarea').focus()`)
      for (const [key, code, keyCode] of [["k", "KeyK", 75], ["e", "KeyE", 69], ["p", "KeyP", 80], ["t", "KeyT", 84]] as const) await page.pressKey(key, code, keyCode, key)
      await until(page, `document.querySelector('.composer textarea').value === 'kept'`, "the composer draft")

      await click(page, pill)
      await until(page, `document.querySelector('.needs-you') === null && ${allActionsHittable}`, "every gate action reachable")
      expect(await page.evaluate(`document.activeElement?.dataset.kind`)).toBe("gate")
      expect(await page.evaluate(`document.querySelector('.composer textarea').value`)).toBe("kept")
      expect(await page.evaluate(`document.querySelectorAll('.board-sheet[data-kind="gate"]').length`)).toBe(1)

      const before = Number(await page.evaluate(`window.remoteDeviceRequests.filter((request) => /permission\\.reply|guardrail\\.reply/.test(request.operation)).length`))
      await click(page, await center(page, '.board-sheet[data-kind="gate"] [data-decision-key="n"]'))
      await until(page, `window.remoteDeviceRequests.filter((request) => /permission\\.reply|guardrail\\.reply/.test(request.operation)).length > ${before}`, "a typed reply from the reached action")
      expect(await page.evaluate(`document.querySelector('.composer textarea').value`)).toBe("kept")
    } finally { await page.close() }
  }, 60_000)
}

test("scrolling a decision that was reached out of reach brings Needs you back", async () => {
  const page = await open("scenario=atelier-board-1440&sessionView=board&details=folded&theme=light", 1440, 440)
  try {
    await until(page, `document.querySelector('.board-sheet[data-kind="gate"] .request') !== null`, "the gate sheet")
    await scrollWorkflowStart(page)
    await until(page, `document.querySelector('.needs-you') !== null`, "the Needs you control")
    await click(page, await center(page, ".needs-you"))
    await until(page, `document.querySelector('.needs-you') === null`, "the gate in reach")
    await scrollWorkflowStart(page)
    await until(page, `document.querySelector('.needs-you') !== null`, "Needs you after the gate scrolled away")
  } finally { await page.close() }
}, 60_000)

test("three pending decisions each get a gate and a live wire, a settled one leaves, and animations off holds still", async () => {
  const page = await open("scenario=atelier-three-gates-1440&sessionView=board&details=folded&theme=dark", 1440, 960)
  try {
    await until(page, `document.querySelectorAll('.canvas .board-sheet[data-kind="gate"]').length === 3`, "three gates")
    await until(page, `document.querySelectorAll('.canvas__wire[data-tone="pending"]:not([data-leaving])').length === 3`, "three pending wires")
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); true`)
    await openWorkflow(page)
    await page.evaluate(`window.dispatchEvent(new Event('resize')); true`)
    await until(page, `document.querySelector('.canvas .needs-you') === null`, "all three gates settled in reach")
    expect(await page.evaluate(`document.querySelector('.canvas').hasAttribute('data-live')`)).toBe(true)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.canvas__wire[data-tone="pending"] .canvas__wire-path')).animationName`, decodeString)).toBe("wire-flow")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.canvas__wire[data-tone="pending"] .canvas__wire-glow')).animationName`, decodeString)).toBe("wire-breathe")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.canvas .board-sheet[data-kind="gate"]')).animationName`, decodeString)).toBe("gate-breathe")
    expect(await page.evaluate(`[...document.querySelectorAll('.canvas__wire[data-tone="pending"] .canvas__wire-path')].filter((path) => getComputedStyle(path).markerEnd.includes('canvas-arrowhead') && document.getElementById('canvas-arrowhead') !== null).length`, decodeNumber)).toBe(3)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('#canvas-arrowhead path')).animationName`, decodeString)).toBe("arrow-breathe")
    expect(await page.evaluate(`(() => {
      const path = document.querySelector('.canvas__wire[data-tone="pending"] .canvas__wire-path')
      const flow = path.getAnimations().find((animation) => animation.animationName === 'wire-flow')
      flow.pause()
      const at = (time) => { flow.currentTime = time; return parseFloat(getComputedStyle(path).strokeDashoffset) }
      const early = at(200), later = at(800)
      flow.play()
      return later < early
    })()`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.canvas .needs-you') === null && [...document.querySelectorAll('.board-sheet[data-kind="gate"] [data-decision-key]')].every((button) => { const box = button.getBoundingClientRect(); const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2); return box.width > 0 && hit !== null && button.contains(hit) })`)).toBe(true)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.canvas .board-sheet[data-kind="gate"]')).animationDuration === getComputedStyle(document.querySelector('.canvas__wire[data-tone="pending"] .canvas__wire-glow')).animationDuration`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.canvas__wire[data-tone="pending"] .canvas__wire-spark')).animationName`, decodeString)).toBe("wire-spark")
    expect(await page.evaluate(`new Set([...document.querySelectorAll('.canvas__wire-spark')].map((spark) => getComputedStyle(spark).animationDelay)).size`, decodeNumber)).toBe(3)
    await page.evaluate(`document.documentElement.dataset.animations = 'off'`)
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.canvas__wire[data-tone="pending"] .canvas__wire-path')).animationName`, decodeString)).toBe("none")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.canvas .board-sheet[data-kind="gate"]')).animationName`, decodeString)).toBe("none")
    expect(await page.evaluate(`getComputedStyle(document.querySelector('.canvas .board-sheet[data-kind="gate"]')).boxShadow.includes('0px 0px 28px 4px')`, decodeBoolean)).toBe(true)
    await page.evaluate(`delete document.documentElement.dataset.animations`)
    await page.evaluate(`document.querySelector('.canvas .board-sheet[data-kind="gate"] [data-decision-key="n"]').click()`)
    await until(page, `document.querySelectorAll('.canvas .board-sheet[data-kind="gate"]').length === 2`, "two gates")
    await until(page, `document.querySelectorAll('.canvas__wire[data-tone="pending"]').length === 2`, "two pending wires after the fade")
  } finally { await page.close() }
}, 60_000)

for (const width of [1440, 1280]) test(`at ${width}px pending wires fan straight across from the raiser's right edge to each gate's left edge at its header, run behind the cards, and three gates fit above the composer`, async () => {
  const page = await open("scenario=atelier-three-gates-1440&sessionView=board&details=folded&theme=dark", width, 960)
  try {
    await until(page, `document.querySelectorAll('.canvas__wire[data-tone="pending"]').length === 3`, "three pending wires")
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove(); true`)
    await openWorkflow(page)
    await Bun.sleep(500)
    const report = await page.evaluate(`(() => {
      const plane = document.querySelector('.canvas__plane')
      const origin = plane.getBoundingClientRect()
      const scale = origin.width / plane.offsetWidth
      const local = (element) => { const box = element.getBoundingClientRect(); return { left: (box.left - origin.left) / scale, top: (box.top - origin.top) / scale, right: (box.right - origin.left) / scale } }
      const sheet = (id) => local(plane.querySelector('[data-sheet-id="' + CSS.escape(id) + '"]'))
      const wires = [...plane.querySelectorAll('.canvas__wire[data-tone="pending"]')].map((wire) => {
        const path = wire.querySelector('.canvas__wire-path')
        const start = path.getPointAtLength(0)
        const end = path.getPointAtLength(path.getTotalLength())
        const from = sheet(wire.dataset.to)
        const gate = sheet(wire.dataset.from)
        const ys = Array.from({ length: 40 }, (_, step) => path.getPointAtLength(path.getTotalLength() * step / 39).y)
        return { start, end, startsAtRaiser: Math.abs(start.x - from.right) < 1, endsAtGate: Math.abs(end.x - gate.left) < 1 && end.y > gate.top && end.y < gate.top + 40, bounded: Math.min(...ys) >= Math.min(start.y, end.y) - 24 && Math.max(...ys) <= Math.max(start.y, end.y) + 24, raiser: wire.dataset.to }
      })
      const agent = wires.filter((wire) => wire.raiser.startsWith('agent'))
      const composer = document.querySelector('.composer-resident').getBoundingClientRect().top
      const lowest = Math.max(...[...document.querySelectorAll('.board-sheet[data-kind="gate"]')].map((gate) => gate.getBoundingClientRect().bottom))
      return JSON.stringify({
        startsAtRaiser: wires.every((wire) => wire.startsAtRaiser),
        endsAtGate: wires.every((wire) => wire.endsAtGate),
        bounded: wires.every((wire) => wire.bounded),
        sharedOrigin: agent.length === 2 && Math.abs(agent[0].start.x - agent[1].start.x) < 0.5 && Math.abs(agent[0].start.y - agent[1].start.y) < 0.5,
        orderedEnds: wires.every((wire, index) => index === 0 || wire.end.y > wires[index - 1].end.y),
        behind: (() => {
          const diff = plane.querySelector('.canvas__group[data-latest] [data-sheet-id^="diff"]').getBoundingClientRect()
          const hits = [[0.3, 0.45], [0.5, 0.6], [0.7, 0.3], [0.5, 0.2]].map(([x, y]) => document.elementFromPoint(diff.left + diff.width * x, diff.top + diff.height * y))
          const wires = plane.querySelector('.canvas__wires')
          const sheets = [...plane.querySelectorAll('[data-sheet-id]')]
          return hits.every((hit) => hit !== null && !wires.contains(hit) && sheets.some((sheet) => sheet.contains(hit))) && sheets.every((sheet) => getComputedStyle(sheet).backgroundColor !== 'rgba(0, 0, 0, 0)') && !(wires.compareDocumentPosition(sheets[0]) & Node.DOCUMENT_POSITION_PRECEDING) && getComputedStyle(wires).zIndex === 'auto' && plane.querySelector('#canvas-wire-dim') === null
        })(),
        fits: lowest <= composer,
      })
    })()`, decodeString)
    expect(report).toBe(JSON.stringify({ startsAtRaiser: true, endsAtGate: true, bounded: true, sharedOrigin: true, orderedEnds: true, behind: true, fits: true }))
  } finally { await page.close() }
}, 60_000)

test("Board minimap keeps short prompts independently reachable during streaming", async () => {
  const page = await open("view=chat&team=two&transcriptProbe=1&sessionView=board&theme=light")
  try {
    await until(page, `document.querySelectorAll('.minimap__target').length >= 12`, "measured prompt groups")
    await page.evaluate(`document.querySelector('.canvas__more').open = true`)
    await page.evaluate(`document.fonts.ready`)
    const sizes = await page.evaluate(`Array.from(document.querySelectorAll('.minimap__target'), button => button.getBoundingClientRect().height)`, decodeArray(decodeNumber))
    expect(Math.min(...sizes)).toBeGreaterThanOrEqual(24)
    await page.evaluate(`document.querySelector('.minimap__target').focus()`)
    await page.evaluate(`transcriptDelta('continued')`)
    await until(page, `document.querySelector('.minimap__target') === document.activeElement`, "keyboard focus on the first prompt")
    expect(await page.evaluate(`(() => {
      const b = document.activeElement.getBoundingClientRect()
      return document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2) === document.activeElement
    })()`)).toBe(true)
  } finally { await page.close() }
}, 30_000)
