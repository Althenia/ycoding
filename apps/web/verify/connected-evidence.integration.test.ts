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
    await until(page, `(() => {
      const row = ${reply}, prior = row.previousElementSibling
      const text = row.querySelector('.transcript-md p')?.getBoundingClientRect()
      return prior?.dataset.messageId === ${attempts}[0].input.id && text && prior.getBoundingClientRect().bottom <= row.getBoundingClientRect().top + 1 &&
        text.top >= document.querySelector('.workspace__scroll').getBoundingClientRect().top && text.bottom <= ${editor}.getBoundingClientRect().top
    })()`)
    await capture(page, `sent-${width}`)
    await page.evaluate(`window.remoteReadingTail('idle')`)
    await until(page, `window.responseStatus() === 'idle' && !document.querySelector('.transcript-navigation[data-running]')`)
    expect(await page.evaluate(`${attempts}.length`)).toBe(1)
    expect(await page.evaluate(`${replay}.length`)).toBe(0)
    expect(await page.evaluate(`[document.documentElement.scrollWidth,innerWidth]`, decodeArray(decodeNumber))).toEqual([width,width])
  } finally { await page.close() }
}, 60_000)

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
