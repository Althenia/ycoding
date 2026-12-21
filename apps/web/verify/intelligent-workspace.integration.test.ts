import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeNumber, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4731
const url = `http://127.0.0.1:${port}/verify/remote.html`
const corpus = (name: string) => Bun.file(`${import.meta.dir}/../../schema/tests/fixtures/ui-v2/${name}.md`).text()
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

const el = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`
const until = async (page: Page, expression: string, label = expression) => {
  const deadline = performance.now() + 20_000
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}
const quiet = async (page: Page) => {
  const deadline = performance.now() + 15_000
  let last = -1
  let steady = 0
  while (performance.now() < deadline) {
    const count = await page.evaluate(`window.requestLog.length`, decodeNumber)
    steady = count === last ? steady + 1 : 0
    last = count
    if (steady >= 12) return
    await Bun.sleep(25)
  }
  throw new Error("Timed out waiting for background requests to settle")
}
const capture = async (page: Page, name: string) => {
  const dir = process.env.YCODING_INTELLIGENT_CAPTURE_DIR
  if (!dir) return
  await page.evaluate(`document.fonts.ready.then(() => true)`)
  await Bun.write(`${dir}/${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}
const editor = el(".composer-resident:not([inert]) .composer__input")

const open = async (width = 1440, height = 900, view = "focus", theme = "light") => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.setReducedMotion(true)
  await page.navigate(`${url}?scenario=connected-evidence-${width >= 1000 ? 1440 : 390}&sessionView=${view}&theme=${theme}`)
  await until(page, `!!${editor}`, "composer")
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: Date.now()} }], [], false)`)
  await quiet(page)
  return page
}
const block = (id: string) => `[data-block="${id}"]`
const output = (id: string, node: string) => `${el(`${block(id)} [data-output="${node}"]`)}?.textContent`
const setNumber = (page: Page, selector: string, value: number) => page.evaluate(`(() => {
  const input = ${el(selector)}
  input.focus(); input.value = '${value}'
  input.dispatchEvent(new Event('change', { bubbles: true })); input.blur()
})()`)
const text = (selector: string) => `${el(selector)}?.textContent`
const read = (page: Page, selector: string) => page.evaluate(text(selector), decodeString)
const press = (page: Page, selector: string) => page.evaluate(`${el(selector)}.click()`)
const choose = (page: Page, selector: string) => page.evaluate(`(() => { const part = ${el(selector)}; if (part.getAttribute("aria-pressed") !== "true") part.click() })()`)
const click = async (page: Page, x: number, y: number) => {
  await page.mouse("mouseMoved", x, y)
  await page.mouse("mousePressed", x, y)
  await page.mouse("mouseReleased", x, y)
}
const completed = async (page: Page, name: string, id: string) => {
  await completedWithoutSettling(page, name, id)
  await quiet(page)
}
const completedWithoutSettling = async (page: Page, name: string, id: string) => {
  const message = `{ id:'${id}', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(await corpus(name))} }], time:{ created: 9100, completed: 9200 } }`
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Can you break down a 50 mm lens in 3D and show me how aperture works?', time: {created: 9000} }, ${message}], [], false)`)
}
const tab = (page: Page, name: string) => page.evaluate(`[...document.querySelectorAll('.atelier-tabs [role=tab]')].find(t => t.textContent.trim().toLowerCase() === '${name}').click()`)
const typeDraft = (page: Page, value: string) => page.evaluate(`(() => { const input = ${editor}; input.focus(); document.execCommand('insertText', false, ${JSON.stringify(value)}) })()`)
const prompts = (page: Page, since: number) => page.evaluate(`JSON.stringify(window.requestLog.slice(${since}).filter(entry => entry.operation === 'session.prompt').map(entry => entry.input))`, decodeString).then(raw => JSON.parse(raw) as unknown[])
const send = async (page: Page) => { await page.evaluate(`${editor}.focus()`); await page.pressKey("Enter", "Enter", 13, "\r") }
const live = (page: Page) => read(page, `[data-answer-trail="lens"] [data-trail-live]`)

test("lens journey: Focus manipulation, Board three lanes and comparison, Timeline snapshot back/compare/restore/fork, Focus continuity and reload", async () => {
  const page = await open()
  try {
    await completed(page, "lens", "msg_lens")
    await until(page, `Number(${el(`${block("lens")} canvas`)}?.dataset.triangles) > 0`, "lens scene")
    expect(await page.evaluate(`${el(`${block("lens")} .scene-view`)}.dataset.renderer`)).toBe("webgl")
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")} .scene-view__part').length`)).toBe(5)
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")} [data-input="stop"] input[type=range]')[0].value`)).toBe("4")
    expect(await page.evaluate(output("lens", "opening"), decodeString)).toContain("17.9")
    expect(await page.evaluate(output("lens", "light"), decodeString)).toContain("41.3")
    expect(await page.evaluate(output("lens", "depth"), decodeString)).toContain("26")
    await page.evaluate(`(() => { const r = ${el(`${block("lens")} .scene-view__explode input[type=range]`)}; r.value = 100; r.dispatchEvent(new Event('input', {bubbles:true})) })()`)
    await capture(page, "01-focus-lens-exploded")
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")} [data-leader-label]').length`)).toBe(5)
    await page.evaluate(`${el(`${block("lens")} canvas`)}.focus()`)
    await page.pressKey("]", "BracketRight", 221, "]")
    await until(page, `document.querySelectorAll('${block("lens")} .scene-view__part[aria-pressed="true"]').length === 1`, "keyboard part selection")

    await choose(page, `${block("lens")} .scene-view__part[data-part="iris"]`)
    expect(await page.evaluate(`${el(`${block("lens")} .scene-view__part[data-part="iris"]`)}.getAttribute('aria-pressed')`)).toBe("true")
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 13)
    await press(page, `${block("lens")} [data-input="rays"] input`)
    await until(page, `${output("lens", "light")}?.includes('5.1')`, "f/8 light intake")
    expect(await page.evaluate(output("lens", "opening"), decodeString)).toContain("6.3")
    await page.evaluate(`[...document.querySelectorAll('${block("lens")} .scenario__actions button')].find(b => b.textContent === 'Save scenario').click()`)
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 0)
    await until(page, `${output("lens", "light")}?.includes('100')`, "f/1.8")
    await page.evaluate(`[...document.querySelectorAll('${block("lens")} .scenario__actions button')].find(b => b.textContent === 'Save scenario').click()`)
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 13)
    await until(page, `document.querySelectorAll('${block("lens")} [data-saved]').length === 2`, "two saved")
    await typeDraft(page, "Why does the iris matter?")

    await tab(page, "board")
    await until(page, `!!${el('[data-action="prompt-view"]')}`, "prompt view toggle")
    expect(await page.evaluate(`!!document.querySelector('.canvas__stage') && getComputedStyle(document.querySelector('.canvas__stage')).display !== 'none'`)).toBe(true)
    await capture(page, "02-board-project")
    await press(page, '[data-action="prompt-view"]')
    await until(page, `!!${el(".prompt-view")}`, "three lanes")
    expect(await page.evaluate(`[...document.querySelectorAll('.prompt-view__lane')].map(lane => lane.dataset.lane)`, decodeArray(decodeString))).toEqual(["chat", "result", "variants"])
    const columns = await page.evaluate(`getComputedStyle(${el(".prompt-view__lanes")}).gridTemplateColumns.split(' ').length`, decodeNumber)
    expect(columns).toBe(3)
    expect(await read(page, "[data-workspace-prompt]")).toContain("50 mm lens")
    expect(await page.evaluate(`document.querySelectorAll('.prompt-view [data-variant]').length`)).toBe(2)
    expect(await page.evaluate(`document.querySelectorAll('.prompt-view [data-variant] svg[data-thumb="curve"]').length`)).toBe(2)
    expect(await page.evaluate(`${el(`.prompt-view ${block("lens")} .scene-view__part[data-part="iris"]`)}.getAttribute('aria-pressed')`)).toBe("true")
    expect(await page.evaluate(`${el(`.prompt-view ${block("lens")} [data-input="stop"] input[type=range]`)}.value`)).toBe("13")
    await capture(page, "03-board-three-lanes")

    await page.evaluate(`document.querySelectorAll('.prompt-view [data-variant] [data-action="pin"]').forEach(button => button.click())`)
    await until(page, `!!${el("[data-compare]")}`, "side by side")
    expect(await page.evaluate(`document.querySelectorAll('[data-compare-card]').length`)).toBe(2)
    expect(await read(page, `[data-compare] [data-row="light"] [data-ratio]`)).toBe("19.8×")
    await capture(page, "04-board-compare")
    await press(page, '[data-action="close-compare"]')
    await until(page, `!${el("[data-compare]")}`, "comparison closed")

    const before = await page.evaluate(`window.requestLog.length`, decodeNumber)
    await page.evaluate(`${el(`.prompt-view ${block("lens")} [data-ask="part"]`)}.click()`)
    await until(page, `document.querySelectorAll('.composer__attachments [data-answer-chip="part"]').length === 1`, "iris chip")
    const preview = await page.evaluate(`${el(".answer-context__preview pre")}.textContent`, decodeString)
    expect(preview).toContain("Iris")
    expect(preview).toContain("revision 1")
    await page.evaluate(`${editor}.focus(); ${editor}.textContent = ''`)
    await typeDraft(page, "Compare f/1.8 and f/8")
    await send(page)
    await until(page, `window.requestLog.slice(${before}).some(entry => entry.operation === 'session.prompt')`, "prompt sent from Board")
    const sent = await prompts(page, before)
    expect(sent).toHaveLength(1)
    expect(JSON.stringify(sent[0])).toContain("Compare f/1.8 and f/8")
    expect(JSON.stringify(sent[0])).toContain("Selected part: Iris")
    await press(page, '[data-action="project-board"]')
    await until(page, `!${el(".prompt-view")} && getComputedStyle(${el(".canvas__stage")}).display !== 'none'`, "full board reachable")
    expect(await page.evaluate(`document.querySelectorAll('.board-sheet').length > 0`)).toBe(true)

    await tab(page, "timeline")
    await until(page, `!!${el(`[data-answer-trail="lens"]`)}`, "timeline trail")
    const trail = (part: string) => `[data-answer-trail="lens"] ${part}`
    const liveBefore = await live(page)
    expect(await read(page, trail("[data-trail-count]"))).toBe("2 snapshots")
    await press(page, trail(`[data-trail-saved]:nth-child(1) [data-action="preview"]`))
    await until(page, `!!${el("[data-snapshot-inspector]")}`, "snapshot preview")
    expect(await read(page, "[data-snapshot-inspector]")).toContain("Live state is unchanged")
    expect(await live(page)).toBe(liveBefore)
    await capture(page, "05-timeline-snapshot-preview")
    await press(page, trail(`[data-action="back"]`))
    await until(page, `!${el("[data-snapshot-inspector]")}`, "back to live")
    expect(await live(page)).toBe(liveBefore)
    await press(page, trail(`[data-trail-saved]:nth-child(2) [data-action="compare"]`))
    await until(page, `!!${el(trail("[data-snapshot-table]"))}`, "compare table")
    expect(await read(page, trail(`[data-snapshot-table] [data-row="light"] [data-ratio]`))).toBe("19.8×")
    await capture(page, "06-timeline-compare")

    await press(page, trail(`[data-trail-saved]:nth-child(2) [data-action="restore"]`))
    await until(page, `document.querySelectorAll('${trail("[data-trail-saved]")}').length === 3`, "f/1.8 restore appended")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(3) span`))).toContain("Restored Scenario 2")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(2) span`))).toContain("Scenario 2")
    expect(await live(page)).toBe("Live · f-number 1.8")
    expect(await live(page)).not.toBe(liveBefore)
    await press(page, trail(`[data-trail-saved]:nth-child(1) [data-action="restore"]`))
    await until(page, `document.querySelectorAll('${trail("[data-trail-saved]")}').length === 4`, "f/8 restore appended")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(4) span`))).toContain("Restored Scenario 1")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(3) span`))).toContain("Restored Scenario 2")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(1) span`))).toContain("Scenario 1")
    expect(await live(page)).toBe(liveBefore)
    const restored = await live(page)
    await press(page, trail(`[data-trail-saved]:nth-child(1) [data-action="fork"]`))
    await until(page, `document.querySelectorAll('${trail("[data-trail-saved]")}').length === 5`, "fork appended")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(5) span`))).toContain("Fork of Scenario 1")
    expect(await live(page)).toBe(restored)
    expect(await read(page, trail("[data-trail-count]"))).toBe("5 snapshots")

    await press(page, trail(`[data-trail-saved]:nth-child(1) [data-action="preview"]`))
    await press(page, trail(`[data-action="ask"]`))
    await until(page, `document.querySelectorAll('.composer__attachments [data-answer-chip="scenario"]').length === 1`, "snapshot chip")
    expect(await page.evaluate(`${el(".answer-context__preview pre")}.textContent`, decodeString)).toMatch(/Referenced snapshot: Scenario 1 \(scn_[0-9a-f]+, saved at revision 1\)/)
    await page.evaluate(`${editor}.focus(); ${editor}.textContent = ''`)
    await typeDraft(page, "Set aperture to f/4")
    const timelineBefore = await page.evaluate(`window.requestLog.length`, decodeNumber)
    await send(page)
    await until(page, `window.requestLog.slice(${timelineBefore}).some(entry => entry.operation === 'session.prompt')`, "prompt sent from Timeline")
    expect(await prompts(page, timelineBefore)).toHaveLength(1)
    expect(await live(page)).toBe(restored)
    await press(page, trail(`[data-action="back"]`))

    await typeDraft(page, "Draft kept across views")
    await tab(page, "focus")
    await until(page, `!!${el(`${block("lens")} [data-output="light"]`)}`, "focus again")
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")}').length`)).toBe(1)
    expect(await page.evaluate(output("lens", "light"), decodeString)).toContain("5.1")
    expect(await page.evaluate(`${el(`${block("lens")} .scene-view__part[data-part="iris"]`)}.getAttribute('aria-pressed')`)).toBe("true")
    expect(await page.evaluate(`${editor}.value ?? ${editor}.textContent`)).toContain("Draft kept across views")
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")} [data-saved]').length`)).toBe(5)
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="rays"] input`)}.checked`)).toBe(true)
    await capture(page, "07-focus-after-restore")
    await press(page, `${block("lens")} .scenario__history li:nth-child(1) [data-saved]`)
    await until(page, `!!${el(`${block("lens")} .intelligent-block__viewing`)}`, "previewing a snapshot in Focus")
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 8)
    await until(page, `!${el(`${block("lens")} .intelligent-block__viewing`)}`, "manipulation leaves the preview")
    await tab(page, "timeline")
    await until(page, `!!${el('[data-answer-trail="lens"]')}`, "timeline after manipulation")
    expect(await page.evaluate(`!!${el("[data-snapshot-inspector]")}`)).toBe(false)
    await tab(page, "focus")

    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=timeline&theme=light`)
    await until(page, `!!${editor}`, "reloaded composer")
    await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Can you break down a 50 mm lens in 3D and show me how aperture works?', time: {created: 9000} }, { id:'msg_lens', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(await corpus("lens"))} }], time:{ created: 9100, completed: 9200 } }], [], false)`)
    await until(page, `!!${el(`[data-answer-trail="lens"]`)}`, "timeline after reload")
    expect(await read(page, trail("[data-trail-count]"))).toBe("5 snapshots")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(3) span`))).toContain("Restored Scenario 2")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(4) span`))).toContain("Restored Scenario 1")
    expect(await read(page, trail(`[data-trail-saved]:nth-child(5) span`))).toContain("Fork of Scenario 1")
    expect(await live(page)).toBe("Live · f-number 4.5")
    await tab(page, "focus")
    await until(page, `!!${el(`${block("lens")} [data-output="light"]`)}`, "focus after reload")
    expect(await page.evaluate(`${el(`${block("lens")} .scene-view__part[data-part="iris"]`)}.getAttribute('aria-pressed')`)).toBe("true")
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="rays"] input`)}.checked`)).toBe(true)
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="stop"] input[type=number]`)}.value`)).toBe("8")
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")} [data-saved]').length`)).toBe(5)
    expect(await page.evaluate(`window.requestLog.filter(entry => ['session.prompt', 'session.scenario.save'].includes(entry.operation)).length`, decodeNumber)).toBe(0)
    await tab(page, "timeline")
    await until(page, `!!${el(`[data-answer-trail="lens"]`)}`, "timeline again")
    await capture(page, "08-timeline-after-reload")
  } finally { await page.close() }
}, 120_000)

test("switching Board, Focus and Timeline while the answer streams keeps one block, the same draft and sends nothing", async () => {
  const page = await open()
  try {
    const text = await corpus("lens")
    await typeDraft(page, "Draft while streaming")
    const before = await page.evaluate(`window.requestLog.length`, decodeNumber)
    const chunk = Math.ceil(text.length / 12)
    for (const [index, view] of (["focus", "board", "timeline", "focus"] as const).entries()) {
      const end = Math.min(text.length, (index + 1) * 3 * chunk)
      for (let at = index * 3 * chunk; at < end; at += 97) await page.evaluate(`transcriptDelta(${JSON.stringify(text.slice(at, Math.min(end, at + 97)))})`)
      await tab(page, view)
      await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === '${view}'`, `${view} shown`)
    }
    await until(page, `${el(block("lens"))}?.dataset.state === 'final'`, "streamed block final")
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")}').length`)).toBe(1)
    expect(await page.evaluate(`${editor}.value ?? ${editor}.textContent`)).toContain("Draft while streaming")
    expect(await page.evaluate(`window.requestLog.slice(${before}).filter(entry => entry.operation === 'session.prompt').length`)).toBe(0)
  } finally { await page.close() }
}, 90_000)

test("a view change morphs the viewer between its real bounds over 390 ms, stays clickable, and reduced motion changes at once", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`, "composer")
    await completed(page, "lens", "msg_lens")
    await until(page, `!!${el(`${block("lens")} .scene-view__stage`)}`, "viewer in Focus")
    await page.evaluate(`(() => {
      window.__vt = { names: [], animations: [] }
      const start = document.startViewTransition.bind(document)
      document.startViewTransition = update => {
        window.__vt.names.push(document.querySelector('${block("lens")} .scene-view__stage')?.style.viewTransitionName ?? '')
        const transition = start(update)
        transition.ready.then(() => {
          window.__vt.animations = document.getAnimations().map(a => ({ target: String(a.effect?.pseudoElement ?? ''), duration: a.effect?.getTiming().duration })).filter(a => a.target.includes('answer-viewer'))
        }).catch(() => {})
        return transition
      }
    })()`)
    await tab(page, "board")
    await until(page, `!!${el('[data-action="prompt-view"]')} && !document.documentElement.classList.contains('atelier-switching')`, "board")
    await press(page, '[data-action="prompt-view"]')
    await until(page, `!!${el(".prompt-view")} && !document.documentElement.classList.contains('atelier-switching')`, "prompt view settled")
    await tab(page, "focus")
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'focus' && !document.documentElement.classList.contains('atelier-switching')`, "focus settled")
    await page.evaluate(`window.__vt.names.length = 0; window.__vt.animations = []`)
    await tab(page, "board")
    await until(page, `!!${el(".prompt-view")} && !document.documentElement.classList.contains('atelier-switching')`, "prompt view returns")
    const seen = JSON.parse(await page.evaluate(`JSON.stringify(window.__vt)`, decodeString)) as { names: string[]; animations: { target: string; duration: number }[]}
    expect(seen.names[0]).toBe("answer-viewer")
    expect(seen.animations.some(item => item.target.includes("group") && item.duration === 390)).toBe(true)
    const target = await page.evaluate(`(() => { const r = [...document.querySelectorAll('.atelier-tabs [role=tab]')].find(t => t.textContent.trim().toLowerCase() === 'timeline').getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2] })()`, decodeArray(decodeNumber))
    await click(page, target[0]!, target[1]!)
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'timeline'`, "a click during the transition lands on Timeline")
    await until(page, `!document.documentElement.classList.contains('atelier-switching')`, "reversed transition settles")
    expect(await page.evaluate(`[...document.querySelectorAll('.scene-view__stage')].every(stage => stage.style.viewTransitionName === '')`)).toBe(true)
    await page.setReducedMotion(true)
    const before = await page.evaluate(`window.__vt.names.length`, decodeNumber)
    await tab(page, "focus")
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'focus'`, "focus at once")
    expect(await page.evaluate(`window.__vt.names.length`, decodeNumber)).toBe(before)
  } finally { await page.close() }
}, 90_000)

const yaw = (page: Page, id: string) => page.evaluate(`${el(`${block(id)} canvas`)}.dataset.yaw`, decodeString)
const stageHeight = (page: Page, id: string) => page.evaluate(`${el(`${block(id)} .scene-view__stage`)}.getBoundingClientRect().height`, decodeNumber)
const exploded = (page: Page, id: string) => page.evaluate(`${el(`${block(id)} .scene-view__explode input[type=number]`)}.value`, decodeString)

test("lens viewer: dragging rotates, Assemble and Explode move the groups, Reset restores the camera, the iris keeps its detail through Expand, and the blur sample follows the stop", async () => {
  const page = await open()
  try {
    await completed(page, "lens", "msg_lens_viewer")
    await until(page, `Number(${el(`${block("lens")} canvas`)}?.dataset.triangles) > 0`, "lens scene")
    await page.evaluate(`${el(`${block("lens")} canvas`)}.scrollIntoView({ block: "center", behavior: "instant" })`)
    const box = await page.evaluate(`(() => { const r = ${el(`${block("lens")} canvas`)}.getBoundingClientRect(); return [r.left, r.top, r.width, r.height] })()`, decodeArray(decodeNumber))
    const middle = [box[0]! + box[2]! / 2, box[1]! + box[3]! / 2] as const
    const first = await yaw(page, "lens")
    const pressed = () => page.evaluate(`document.querySelectorAll('${block("lens")} .scene-view__part[aria-pressed="true"]').length`, decodeNumber)
    const selected = await pressed()
    await page.mouse("mouseMoved", middle[0], middle[1])
    await page.mouse("mousePressed", middle[0], middle[1])
    for (let step = 1; step <= 8; step++) await page.mouse("mouseMoved", middle[0] + step * 18, middle[1], true)
    await page.mouse("mouseReleased", middle[0] + 144, middle[1])
    await until(page, `${el(`${block("lens")} canvas`)}.dataset.yaw !== ${JSON.stringify(first)}`, "drag rotates")
    expect(await pressed()).toBe(selected)
    await press(page, `${block("lens")} [aria-label="Reset camera"]`)
    await until(page, `${el(`${block("lens")} canvas`)}.dataset.yaw === ${JSON.stringify(first)}`, "reset restores the camera")

    expect(await exploded(page, "lens")).toBe("100")
    await until(page, `document.querySelectorAll('${block("lens")} [data-leader-label]').length === 5`, "leader labels at open")
    const geometry = await page.evaluate(`(() => { const b = ${el(block("lens"))}; const h = n => b.querySelector(n).getBoundingClientRect().height; return [h('.scene-view__parts'), h('.scene-view__stage'), h('.scene-view__explode'), getComputedStyle(b.querySelector('.intelligent-block__body')).gridTemplateColumns.split(' ').length] })()`, decodeArray(decodeNumber))
    expect(geometry[0]!).toBeLessThanOrEqual(48)
    expect(geometry[1]!).toBeGreaterThan(geometry[0]! * 6)
    expect(geometry[2]!).toBeLessThanOrEqual(56)
    expect(geometry[3]).toBe(2)
    await press(page, `${block("lens")} [data-action="assemble"]`)
    await until(page, `${el(`${block("lens")} .scene-view__explode input[type=number]`)}.value === '0'`, "assembled")
    await until(page, `document.querySelectorAll('${block("lens")} [data-leader-label]').length === 0`, "labels gone")
    await press(page, `${block("lens")} [data-action="explode"]`)
    await until(page, `${el(`${block("lens")} .scene-view__explode input[type=number]`)}.value === '100'`, "exploded again")
    await until(page, `document.querySelectorAll('${block("lens")} [data-leader-label]').length === 5`, "leader labels")

    await choose(page, `${block("lens")} .scene-view__part[data-part="iris"]`)
    const detail = () => read(page, `${block("lens")} .scene-view__detail-head h4`)
    expect(await detail()).toBe("Iris")
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 13)
    await until(page, `${output("lens", "light")}?.includes('5.1')`, "ƒ/8")
    const background = `${block("lens")} [data-view="background"]`
    expect(await page.evaluate(`${el(`${background} .scenario__blur-sample`)}.style.getPropertyValue('--blur')`, decodeString)).toBe("0.194")
    expect(await read(page, `${background} figcaption`)).toBe("Background blur · illustration: 19% of maximum blur strength. Illustration, not a photograph.")
    expect(await page.evaluate(`${el(`${background} [role=img]`)}.getAttribute('aria-label')`, decodeString)).toBe("Background blur · illustration: 19% of maximum blur strength. Illustration, not a photograph.")
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 0)
    await until(page, `${el(`${background} .scenario__blur-sample`)}.style.getPropertyValue('--blur') === '1.000'`, "ƒ/1.8 blur")
    expect(await read(page, `${background} figcaption`)).toContain("100% of maximum blur strength")
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 4)
    await until(page, `${el(`${background} .scenario__blur-sample`)}.style.getPropertyValue('--blur') === '0.615'`, "ƒ/2.8 blur")

    const inline = await stageHeight(page, "lens")
    await press(page, `${block("lens")} [data-action="expand"]`)
    await until(page, `${el(block("lens"))}.dataset.expanded === "true"`, "expanded")
    await until(page, `${el(`${block("lens")} .scene-view__stage`)}.getBoundingClientRect().height > ${inline}`, "taller stage")
    expect(await detail()).toBe("Iris")
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="stop"] input[type=number]`)}.value`)).toBe("4")
    expect(await exploded(page, "lens")).toBe("100")
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")}').length`)).toBe(1)
    await page.evaluate(`${el(block("lens"))}.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }))`)
    await until(page, `!${el(block("lens"))}.dataset.expanded && document.activeElement === ${el(`${block("lens")} [data-action="expand"]`)}`, "collapsed")
    expect(await detail()).toBe("Iris")
    expect(await stageHeight(page, "lens")).toBe(inline)
  } finally { await page.close() }
}, 60_000)

test("lens presets: the Portrait choice sets ƒ/1.8 with the rays off and the Manual label returns when a control moves", async () => {
  const page = await open()
  try {
    await completed(page, "lens", "msg_lens_presets")
    await until(page, `Number(${el(`${block("lens")} canvas`)}?.dataset.triangles) > 0`, "lens scene")
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 13)
    await until(page, `${output("lens", "light")}?.includes('5.1')`, "ƒ/8")
    await press(page, `${block("lens")} [data-input="rays"] input`)
    await until(page, `${el(`${block("lens")} [data-input="rays"] input`)}.checked === true`, "rays on")
    const portrait = `[...document.querySelectorAll('${block("lens")} .scenario__presets button')].find(button => button.textContent.trim() === 'Portrait')`
    expect(await page.evaluate(`!!${portrait}`)).toBe(true)
    await page.evaluate(`${portrait}.click()`)
    await until(page, `${output("lens", "light")}?.includes('100')`, "portrait light")
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="stop"] input[type=range]`)}.value`)).toBe("0")
    expect(await page.evaluate(output("lens", "opening"), decodeString)).toContain("27.8")
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="rays"] input`)}.checked`)).toBe(false)
    expect(await page.evaluate(`${portrait}.getAttribute('aria-pressed')`, decodeString)).toBe("true")
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 4)
    await until(page, `${portrait}.getAttribute('aria-pressed') === 'false'`, "preset released")
    const preset = (name: string) => page.evaluate(`[...document.querySelectorAll('${block("lens")} .scenario__presets button')].find(button => button.textContent.trim() === '${name}').click()`)
    await preset("Landscape")
    await until(page, `${output("lens", "light")}?.includes('5.1')`, "landscape")
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="stop"] input[type=range]`)}.value`)).toBe("13")
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="rays"] input`)}.checked`)).toBe(false)
    await preset("Everyday")
    await until(page, `${output("lens", "opening")}?.includes('17.9')`, "everyday")
    expect(await page.evaluate(`${el(`${block("lens")} [data-input="stop"] input[type=range]`)}.value`)).toBe("4")
  } finally { await page.close() }
}, 60_000)

test("wheel speeds: two gears at one cadence show their own speeds and the gain, and the cadence rescales both without a runtime operation", async () => {
  const page = await open()
  try {
    await completed(page, "wheel-speeds", "msg_wheels")
    await until(page, `${output("wheel-speeds", "speed-a")} === '13.23 km/h'`, "default speeds")
    expect(await page.evaluate(output("wheel-speeds", "speed-b"), decodeString)).toBe("30.24 km/h")
    expect(await page.evaluate(output("wheel-speeds", "speed-gain"), decodeString)).toBe("17.01 km/h")
    expect(await page.evaluate(output("wheel-speeds", "speed-multiple"), decodeString)).toContain("2.286")
    await quiet(page)
    const before = await page.evaluate(`window.requestLog.length`, decodeNumber)
    await page.evaluate(`${el(`${block("wheel-speeds")} [data-input="gear-a"] [data-value="4"]`)}.click()`)
    await page.evaluate(`${el(`${block("wheel-speeds")} [data-input="gear-b"] [data-value="5"]`)}.click()`)
    await until(page, `${output("wheel-speeds", "speed-a")} === '20.16 km/h' && ${output("wheel-speeds", "speed-b")} === '23.52 km/h'`, "gears 4 and 5")
    expect(await page.evaluate(output("wheel-speeds", "speed-gain"), decodeString)).toBe("3.36 km/h")
    await setNumber(page, `${block("wheel-speeds")} [data-input="cadence"] input[type=number]`, 60)
    await until(page, `${output("wheel-speeds", "speed-a")} === '15.12 km/h'`, "cadence 60")
    expect(await page.evaluate(output("wheel-speeds", "speed-b"), decodeString)).toBe("17.64 km/h")
    expect(await page.evaluate(output("wheel-speeds", "speed-gain"), decodeString)).toBe("2.52 km/h")
    expect(await page.evaluate(output("wheel-speeds", "speed-multiple"), decodeString)).toContain("1.167")
    expect(await page.evaluate(`JSON.stringify(window.requestLog.slice(${before}).map(entry => entry.operation))`, decodeString)).toBe("[]")
  } finally { await page.close() }
}, 60_000)

test("queue plans: Baseline, Six workers and Faster service each show their own capacity, backlog and latency from the shared fixture", async () => {
  const page = await open()
  try {
    await completed(page, "queue", "msg_queue")
    await until(page, `${output("queue", "capacity")} === '80 items/s'`, "baseline")
    await quiet(page)
    const plan = (name: string) => page.evaluate(`[...document.querySelectorAll('${block("queue")} .scenario__presets button')].find(button => button.textContent.trim() === '${name}').click()`)
    const before = await page.evaluate(`window.requestLog.length`, decodeNumber)
    expect(await page.evaluate(output("queue", "peak"), decodeString)).toBe("1,200 items")
    expect(await page.evaluate(output("queue", "latency"), decodeString)).toBe("15,050 ms")
    expect(await page.evaluate(output("queue", "clear"), decodeString)).toBe("90 s")
    await plan("Six workers")
    await until(page, `${output("queue", "capacity")} === '120 items/s'`, "six workers")
    expect(await page.evaluate(output("queue", "peak"), decodeString)).toBe("0 items")
    expect(await page.evaluate(output("queue", "latency"), decodeString)).toBe("50 ms")
    expect(await page.evaluate(output("queue", "clear"), decodeString)).toBe("30 s")
    expect(await page.evaluate(`${el(`${block("queue")} [data-input="workers"] input[type=number]`)}.value`)).toBe("6")
    await plan("Faster service")
    await until(page, `${output("queue", "capacity")} === '133 items/s'`, "faster service")
    expect(await page.evaluate(output("queue", "peak"), decodeString)).toBe("0 items")
    expect(await page.evaluate(output("queue", "latency"), decodeString)).toBe("30 ms")
    expect(await page.evaluate(`${el(`${block("queue")} [data-input="service"] input[type=number]`)}.value`)).toBe("30")
    await plan("Baseline")
    await until(page, `${output("queue", "capacity")} === '80 items/s' && ${output("queue", "peak")} === '1,200 items'`, "baseline again")
    expect(await page.evaluate(`JSON.stringify(window.requestLog.slice(${before}).map(entry => entry.operation))`, decodeString)).toBe("[]")
  } finally { await page.close() }
}, 60_000)

type Box = readonly [number, number, number, number]
const overlaps = (a: Box, b: Box) => a[0] < b[2] - 1 && b[0] < a[2] - 1 && a[1] < b[3] - 1 && b[1] < a[3] - 1
const boxes = async (page: Page, selector: string): Promise<Box[]> => (await page.evaluate(`[...document.querySelectorAll(${JSON.stringify(selector)})].map(node => { const r = node.getBoundingClientRect(); return [r.left, r.top, r.right, r.bottom] })`, decodeArray(decodeArray(decodeNumber)))).map(values => [values[0]!, values[1]!, values[2]!, values[3]!])

for (const [name, width, height, theme, leaders] of [["wide light", 1440, 900, "light", 5], ["wide dark", 1440, 900, "dark", 5], ["narrow light", 390, 844, "light", 0], ["narrow dark", 390, 844, "dark", 0]] as const) {
  test(`lens ${name}: the exploded and assembled model is framed inside the stage between clear labels, the camera controls and the hint, from any rotation`, async () => {
    const page = await open(width, height, "focus", theme)
    try {
      await completed(page, "lens", `msg_geometry_${name.replace(" ", "_")}`)
      const canvas = `${block("lens")} canvas`
      await until(page, `Number(${el(canvas)}?.dataset.triangles) > 0 && !!${el(canvas)}.dataset.extent`, "lens scene")
      await page.evaluate(`${el(canvas)}.scrollIntoView({ block: "center", behavior: "instant" })`)
      const stage = (await boxes(page, `${block("lens")} .scene-view__stage`))[0]!
      const local = (box: Box): Box => [box[0] - stage[0], box[1] - stage[1], box[2] - stage[0], box[3] - stage[1]]
      const extent = async (): Promise<Box> => (await page.evaluate(`${el(canvas)}.dataset.extent`, decodeString)).split(",").map(Number) as unknown as Box
      const fits = (model: Box, area: Box) => model[0] >= area[0] - 1 && model[1] >= area[1] - 1 && model[2] <= area[2] + 1 && model[3] <= area[3] + 1
      const fill = (model: Box, area: Box) => Math.max((model[2] - model[0]) / (area[2] - area[0]), (model[3] - model[1]) / (area[3] - area[1]))
      const stageBox: Box = [0, 0, stage[2] - stage[0], stage[3] - stage[1]]
      const checkExploded = async () => {
        const model = await extent()
        const labels = (await boxes(page, `${block("lens")} [data-leader-label]`)).map(local)
        expect(labels).toHaveLength(leaders)
        const others = [...(await boxes(page, `${block("lens")} .scene-view__camera`)), ...(await boxes(page, `${block("lens")} .scene-view__hint`))].map(local)
        labels.forEach((label, index) => {
          expect(fits(label, stageBox)).toBe(true)
          others.forEach(other => expect(overlaps(label, other)).toBe(false))
          labels.slice(index + 1).forEach(next => expect(overlaps(label, next)).toBe(false))
          expect(overlaps(label, model)).toBe(false)
        })
        others.forEach(other => expect(overlaps(model, other)).toBe(false))
        expect(fits(model, stageBox)).toBe(true)
        expect(fill(model, stageBox)).toBeGreaterThan(leaders ? 0.75 : 0.6)
      }
      await capture(page, `lens-geometry-${name.replace(" ", "-")}-exploded`)
      await checkExploded()
      if (leaders) {
        const top = (await boxes(page, block("lens")))[0]![1]
        const aperture = (await boxes(page, `${block("lens")} [data-input="stop"] input[type=range]`))[0]!
        const primary = `${block("lens")} .intelligent-block__panel [data-primary]`
        const readout = (await boxes(page, primary))[0]!
        const firstInput = (await boxes(page, `${block("lens")} .intelligent-block__panel .scenario__input`))[0]!
        expect(readout[3]).toBeLessThanOrEqual(firstInput[1] + 1)
        expect(await page.evaluate(`parseFloat(getComputedStyle(${el(`${primary} dd`)}).fontSize)`, decodeNumber)).toBeGreaterThanOrEqual(28)
        const reading = () => page.evaluate(`${el(`${primary} dd`)}.textContent`, decodeString)
        const before = await reading()
        expect(before).toContain("2.8")
        await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 13)
        await until(page, `${el(`${primary} dd`)}.textContent !== ${JSON.stringify(before)}`, "primary readout follows the control")
        await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 4)
        await until(page, `${el(`${primary} dd`)}.textContent === ${JSON.stringify(before)}`, "primary readout returns")
        const save = (await boxes(page, `${block("lens")} [data-action="save"]`))[0]!
        const stats = (await boxes(page, `${block("lens")} .intelligent-block__panel > .scenario__outputs[data-part="rest"]`)).at(0)!
        const blur = (await boxes(page, `${block("lens")} .scenario__blur`))[0]!
        expect(aperture[3] - top).toBeLessThan(330)
        expect(stats[3] - top).toBeLessThan(520)
        expect(blur[3] - top).toBeLessThan(660)
        expect(save[1]).toBeGreaterThan(blur[1])
        expect(await page.evaluate(`${el(`${block("lens")} [data-action="save"]`)}.disabled`)).toBe(false)
        const plane = await page.evaluate(`(() => { const c = getComputedStyle(${el(`${block("lens")} .scene-view__stage`)}).backgroundColor.match(/[0-9.]+/g).map(Number); return (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) / 255 })()`, decodeNumber)
        expect(plane).toBeLessThan(0.2)
        const bar = (await boxes(page, `${block("lens")} .scene-view__camera`))[0]!
        const assemble = `${block("lens")} .scene-view__camera [data-action="assemble"]`
        expect(bar[3]).toBeLessThanOrEqual(stage[1] + 1)
        expect(await page.evaluate(`${el(`${block("lens")} .scene-view__camera [data-action="explode"]`)}.getAttribute("aria-pressed")`, decodeString)).toBe("true")
        expect(await page.evaluate(`${el(assemble)}.getAttribute("aria-pressed")`, decodeString)).toBe("false")
        expect(await page.evaluate(`${el(canvas)}.dataset.environment`, decodeString)).toBe("true")
        await press(page, `${block("lens")} .scene-view__part[data-part="iris"]`)
        const detail = await page.evaluate(`${el(`${block("lens")} .scene-view__detail`)}.textContent`, decodeString)
        expect(detail).not.toContain("Iris blade")
        await press(page, `${block("lens")} .scene-view__part[data-part="iris"]`)
      }
      for (const key of ["ArrowLeft", "ArrowLeft", "ArrowRight", "ArrowRight", "ArrowRight", "ArrowUp"]) {
        await page.evaluate(`${el(canvas)}.dispatchEvent(new KeyboardEvent("keydown", { key: ${JSON.stringify(key)}, bubbles: true, cancelable: true }))`)
      }
      await page.evaluate(`(() => { const part = ${el(`${block("lens")} .scene-view__part[data-part="iris"]`)}; if (part.getAttribute("aria-pressed") === "true") part.click() })()`)
      await press(page, `${block("lens")} [aria-label="Fit assembly"]`)
      await until(page, `${el(canvas)}.dataset.cameraGlide === undefined`, "fit settled")
      await checkExploded()
      await press(page, `${block("lens")} [data-action="assemble"]`)
      await until(page, `${el(canvas)}.dataset.assemblyGlide === undefined && ${el(`${block("lens")} .scene-view__explode input[type=number]`)}.value === '0'`, "assembled")
      await press(page, `${block("lens")} [aria-label="Reset camera"]`)
      await until(page, `${el(canvas)}.dataset.cameraGlide === undefined`, "reset settled")
      const assembled = await extent()
      expect(fits(assembled, stageBox)).toBe(true)
      expect(fill(assembled, stageBox)).toBeGreaterThan(0.6)
      expect((await boxes(page, `${block("lens")} [data-leader-label]`)).length).toBe(0)
      await capture(page, `lens-geometry-${name.replace(" ", "-")}-assembled`)
    } finally { await page.close() }
  }, 90_000)
}
test("Board previews the saved revision once, restores live values, and preserves draft and camera across views", async () => {
  const page = await open()
  try {
    await completed(page, "lens", "msg_lens")
    await until(page, `Number(${el(`${block("lens")} canvas`)}?.dataset.triangles) > 0`)
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 13)
    await page.evaluate(`[...document.querySelectorAll('${block("lens")} .scenario__actions button')].find(b => b.textContent === 'Save scenario').click()`)
    await until(page, `!!${el('[data-saved]')}`)
    await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 0)
    await choose(page, `${block("lens")} .scene-view__part[data-part="iris"]`)
    await page.evaluate(`${el(`${block("lens")} canvas`)}.focus()`)
    const originalCamera = await yaw(page, "lens")
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    await until(page, `${el(`${block("lens")} canvas`)}.dataset.yaw !== ${JSON.stringify(originalCamera)}`, "camera rotated")
    const camera = await yaw(page, "lens")
    await typeDraft(page, "Keep the aperture draft")
    await tab(page, "board")
    const saved = '.session-board__saved-section .session-board__saved-btn'
    await until(page, `!!${el(saved)}`)
    await page.evaluate(`${el(saved)}.focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `!!${el('.prompt-view')}`)
    expect(await page.evaluate(`document.activeElement === ${el('[data-action="project-board"]')}`)).toBe(true)
    expect(await page.evaluate(`document.querySelectorAll('${block("lens")}').length`)).toBe(1)
    expect(await page.evaluate(`${el('.prompt-view [data-variant] [data-action="open"]')}.getAttribute('aria-pressed')`)).toBe("true")
    expect(await read(page, '.prompt-view [data-variant]')).toContain("revision 1")
    await press(page, '.prompt-view [data-variant] [data-action="open"]')
    await press(page, '[data-action="project-board"]')
    await until(page, `!!${el(saved)}`)
    expect(await page.evaluate(`document.activeElement === ${el(saved)}`)).toBe(true)
    for (const view of ["timeline", "focus", "board"]) {
      await tab(page, view)
      await until(page, `!!${el(`${block("lens")} canvas`)}`)
      expect(await yaw(page, "lens")).toBe(camera)
      expect(await page.evaluate(`${el(`${block("lens")} .scene-view__part[data-part="iris"]`)}.getAttribute('aria-pressed')`)).toBe("true")
      expect(await page.evaluate(`${el(`${block("lens")} [data-input="stop"] input[type=range]`)}.value`)).toBe("0")
      expect(await page.evaluate(`${editor}.value`)).toBe("Keep the aperture draft")
    }
  } finally { await page.close() }
}, 60_000)

test("Board streams the current turn without replacing the focused prompt or scrolling the reader", async () => {
  const page = await open(1440, 900, "board", "dark")
  try {
    const update = (text: string) => page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Review the budget', time:{created:9000} }, { id:'msg_stream', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{type:'text', text:${JSON.stringify(text)}}], time:{created:9100} }], [], true)`)
    await update("Budget in review")
    await until(page, `!!${el('.session-board__prompt-btn')}`)
    await page.evaluate(`window.boardPrompt = ${el('.session-board__prompt-btn')}; window.boardPrompt.focus(); window.boardTop = window.boardPrompt.getBoundingClientRect().top`)
    await update("Budget in review: three items")
    expect(await read(page, '[data-board-lane="result"]')).toContain("Budget in review: three items")
    expect(await page.evaluate(`document.activeElement === window.boardPrompt`)).toBe(true)
    expect(await page.evaluate(`Math.abs(window.boardPrompt.getBoundingClientRect().top - window.boardTop)`, decodeNumber)).toBeLessThanOrEqual(1)
  } finally { await page.close() }
}, 45_000)

test("Timeline follows only the current prompt and opens the inspected event in Focus without a stale viewer", async () => {
  const page = await open(1440, 900, "timeline", "dark")
  try {
    const lens = await corpus("lens")
    await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Explain the lens', time:{created:9000} }, { id:'msg_lens', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{type:'text', text:${JSON.stringify(lens)}}], time:{created:9100, completed:9200} }, { id:'msg_next', type:'user', text:'Explain the invoice', time:{created:12000} }, { id:'msg_plain', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{type:'text', text:'The invoice is paid.'}], time:{created:12500, completed:15000} }], [], false)`)
    await until(page, `!!${el('[data-sheet-id="event:prompt:msg_next"]')}`)
    expect(await page.evaluate(`!!${el('[data-timeline-live]')}`)).toBe(false)
    await press(page, '[aria-controls="reader-changes"]')
    await until(page, `!!${el('#reader-changes .reader-evidence')}`)
    await press(page, '[data-sheet-id="event:prompt:msg_ask"]')
    await until(page, `!!${el('[data-timeline-live] [data-block="lens"]')}`)
    await press(page, '[data-sheet-id="event:prompt:msg_next"]')
    expect(await page.evaluate(`!!${el('[data-timeline-live]')}`)).toBe(false)
    expect(await page.evaluate(`${el('[data-sheet-id="event:prompt:msg_next"]')}.closest('li').querySelector('time')?.dateTime`)).toBe(new Date(12000).toISOString())
    await press(page, '.timeline-view__head [data-action="open-focus"]')
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'focus'`)
    expect(await page.evaluate(`document.body.innerText`)).toContain("Explain the invoice")
  } finally { await page.close() }
}, 45_000)

test("a source replacement while Board is away cannot reopen the old prompt view for reused message IDs", async () => {
  const page = await open(1100, 760, "board", "dark")
  try {
    await completed(page, "lens", "msg_scope")
    await until(page, `!!${el('.session-board__prompt-view-btn')}`)
    await press(page, '.session-board__prompt-view-btn')
    await until(page, `!!${el('.prompt-view')}`)
    await tab(page, "focus")
    await until(page, `!!${el('.conversation-pane[data-session-view="focus"]')}`)
    await page.evaluate(`remoteReadingTail('epoch')`)
    await until(page, `providerAuthState().view?.sourceEpoch === "epoch_reading"`)
    await tab(page, "board")
    await until(page, `!!${el('.canvas')}`)
    expect(await page.evaluate(`!!${el('.prompt-view')}`)).toBe(false)
    expect(await page.evaluate(`!!${el('.session-board [data-block="lens"]')}`)).toBe(true)
  } finally { await page.close() }
}, 45_000)

test("Timeline clears the inspected event when the source changes with the same IDs", async () => {
  const page = await open(1440, 900, "timeline", "dark")
  try {
    await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Compare the plans', time:{created:9000} }, { id:'msg_second', type:'user', text:'Check the result', time:{created:12000} }], [], false)`)
    await press(page, '[aria-controls="reader-changes"]')
    await until(page, `!!${el('#reader-changes .reader-evidence')}`)
    const card = el('[data-sheet-id="event:prompt:msg_ask"]')
    await page.evaluate(`${card}.click()`)
    expect(await page.evaluate(`${card}.getAttribute('aria-pressed')`)).toBe("true")
    await page.evaluate(`transcriptRefresh()`)
    expect(await page.evaluate(`${card}.getAttribute('aria-pressed')`)).toBe("true")
    await page.evaluate(`remoteReadingTail('epoch')`)
    await until(page, `providerAuthState().view?.sourceEpoch === 'epoch_reading'`)
    expect(await page.evaluate(`${card}.getAttribute('aria-pressed')`)).not.toBe("true")
    expect(await page.evaluate(`${el('#reader-changes .reader-evidence')}.innerText`)).toContain("Check the result")
  } finally { await page.close() }
}, 45_000)

for (const [width, theme] of [[1100, "dark"], [390, "light"]] as const) test(`Board keeps partial text before its cause once across refresh and replaces both on successful recovery at ${width}px`, async () => {
  const page = await open(width, 860, "board", theme)
  try {
    const ask = { id: "msg_ask", type: "user", text: "Check the balance", time: { created: 9000 } }
    const assistant = { type: "assistant", agent: "YCoding", model: { id: "illustration", providerID: "synthetic" } }
    const process = { ...assistant, id: "msg_process", content: [{ type: "text", text: "Starting inspection", phase: "commentary" }], time: { created: 9100, completed: 9200 } }
    const failed = { ...assistant, id: "msg_answer", content: [{ type: "text", text: "Partial balance 13", phase: "final_answer" }], error: { code: "partial", message: "Stream closed unexpectedly" }, time: { created: 9300, completed: 9400 } }
    const recovered = { ...assistant, id: "msg_recovered", content: [{ type: "text", text: "Balance 18", phase: "final_answer" }], time: { created: 9500, completed: 9600 } }
    const snapshot = [ask, process, failed]
    await page.evaluate(`responseSnapshot(${JSON.stringify(snapshot)}, [], false)`)
    const lane = '[data-board-lane="result"]'
    await until(page, `${text(lane)}?.includes('Partial balance 13')`)
    const assertFailure = async () => {
      const result = await read(page, lane)
      expect(result).toMatch(/Partial balance 13[\s\S]*Stream closed unexpectedly/)
      expect(result).not.toContain("No answer reported")
      const all = await read(page, ".conversation-pane")
      expect(all.match(/Stream closed unexpectedly/g)).toHaveLength(1)
      expect(all.match(/Partial balance 13/g)).toHaveLength(1)
      expect(all).not.toContain("Starting inspection")
    }
    await assertFailure()
    await page.evaluate(`${el(lane)}.scrollIntoView({ block: 'center' })`)
    await until(page, `Array.from(${el(lane)}.querySelectorAll('.session-board__prose')).every(p => p.getBoundingClientRect().height > 0 && p.scrollWidth <= p.clientWidth + 1 && p.getBoundingClientRect().bottom <= innerHeight && p.getBoundingClientRect().top >= 0)`)
    await capture(page, `board-partial-${width}`)
    await page.evaluate(`transcriptRefresh()`)
    await assertFailure()
    await page.evaluate(`responseSnapshot(${JSON.stringify([...snapshot, recovered])}, [], false)`)
    await until(page, `${text(lane)}?.includes('Balance 18')`)
    const result = await read(page, ".conversation-pane")
    expect(result.match(/Balance 18/g)).toHaveLength(1)
    expect(result).not.toContain("Partial balance 13")
    expect(result).not.toContain("Stream closed unexpectedly")
    expect(await page.evaluate(`window.requestLog.filter(row => row.operation === 'session.prompt').length`)).toBe(0)
  } finally { await page.close() }
}, 45_000)
