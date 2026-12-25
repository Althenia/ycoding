import { afterAll, beforeAll, expect, test } from "bun:test"
import { MutationClass, remotePayloadCodecs } from "@ycoding-ai/remote"
import { decodeArray, decodeNumber, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4672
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
}, 240_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const el = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`
const until = async (page: Page, expression: string, label = expression) => {
  const deadline = performance.now() + 60_000
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}
const capture = async (page: Page, name: string) => {
  const dir = process.env.YCODING_INTELLIGENT_CAPTURE_DIR
  if (!dir) return
  await page.evaluate(`document.fonts.ready.then(() => true)`)
  await Bun.write(`${dir}/${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}
const editor = el(".composer-resident:not([inert]) .composer__input")
const requests = `window.remoteDeviceRequests.length`
const privileged = `window.remoteMutationReport().length`
const changes = (operations: readonly string[]) => operations.filter(operation => !operation.endsWith("usageReport") && remotePayloadCodecs.get(operation)?.operation.mutation !== MutationClass.READ)
const operationsSince = async (page: Page, before: number) => JSON.stringify(changes(await page.evaluate(`window.remoteDeviceRequests.slice(${before}).map(r => r.operation)`, decodeArray(decodeString))))

const open = async (width = 1440, height = 900, view = "focus") => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.setReducedMotion(true)
  await page.navigate(`${url}?scenario=connected-evidence-${width >= 1000 ? 1440 : 390}&sessionView=${view}&theme=light&telemetryConsent=undecided`)
  await until(page, `!!${editor}`, "composer")
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: Date.now()} }], [], false)`)
  return page
}
const stream = (page: Page, text: string, size = text.length) => (async () => {
  for (let at = 0; at < text.length; at += size) await page.evaluate(`transcriptDelta(${JSON.stringify(text.slice(at, at + size))})`)
})()
const click = async (page: Page, x: number, y: number) => {
  await page.mouse("mouseMoved", x, y)
  await page.mouse("mousePressed", x, y)
  await page.mouse("mouseReleased", x, y)
}
const drag = async (page: Page, from: readonly [number, number], to: readonly [number, number]) => {
  await page.mouse("mouseMoved", from[0], from[1])
  await page.mouse("mousePressed", from[0], from[1])
  for (let step = 1; step <= 8; step++) await page.mouse("mouseMoved", from[0] + (to[0] - from[0]) * step / 8, from[1] + (to[1] - from[1]) * step / 8, true)
  await page.mouse("mouseReleased", to[0], to[1])
}
const block = (id: string) => `[data-block="${id}"]`
const focusBlock = (id: string) => `[data-message-id] ${block(id)}`
const boardShown = (id: string) => `!!${el('[data-board-lane="result"]')} && !${el(focusBlock(id))}`
const output = (id: string, node: string) => `${el(`${block(id)} [data-output="${node}"]`)}?.textContent`
const quiet = (page: Page, expression: string) => page.evaluate(`new Promise((resolve, reject) => {
  const deadline = performance.now() + 60_000
  let last = '', stable = 0
  const tick = () => {
    const now = ${expression}
    stable = now === last ? stable + 1 : 0
    last = now
    if (stable >= 30) return resolve(now)
    if (performance.now() > deadline) return reject(new Error('never settled: ' + now))
    requestAnimationFrame(tick)
  }
  tick()
})`, decodeString)
const waitFor = (find: string, act: string, label: string) => `new Promise((resolve, reject) => {
  const deadline = performance.now() + 60_000
  const step = () => {
    const found = ${find}
    if (found) return resolve((${act})(found))
    if (performance.now() > deadline) return reject(new Error(${JSON.stringify(`Timed out waiting for ${label}`)}))
    requestAnimationFrame(step)
  }
  step()
})`
const setNumber = (page: Page, selector: string, value: number) => page.evaluate(waitFor(el(selector), `input => {
  input.focus(); input.value = '${value}'
  input.dispatchEvent(new Event('change', { bubbles: true })); input.blur()
  return true
}`, selector))
const segments = (page: Page) => page.evaluate(`[...document.querySelector('[data-message-id="msg_follow"] .transcript-md').children].flatMap(node => node.matches('[data-block]') ? ['block:' + node.dataset.block] : node.querySelector('[data-block]') ? ['block:' + node.querySelector('[data-block]').dataset.block] : node.textContent.trim() ? ['text'] : []).filter((entry, index, all) => entry !== 'text' || all[index - 1] !== 'text')`, decodeArray(decodeString))

test("bicycle: a real WebGL assembly with selectable groups, linked gears and a reversible explosion", async () => {
  const page = await open()
  try {
    await stream(page, await corpus("bicycle"), 97)
    await until(page, `Number(${el(`${block("bike")} canvas`)}?.dataset.triangles) > 0`, "WebGL triangles")
    expect(await page.evaluate(`${el(`${block("bike")} .scene-view`)}.dataset.renderer`)).toBe("webgl")
    expect(await segments(page)).toEqual(["text", "block:bike", "text"])
    expect(await page.evaluate(`[...document.querySelectorAll('${block("bike")} .scene-view__part')].map(b => b.textContent)`, decodeArray(decodeString))).toEqual(["Frame", "Wheels", "Drivetrain", "Brakes", "Cockpit"])
    expect(await page.evaluate(output("bike", "speed"))).toBe("20.16 km/h")
    expect(await page.evaluate(`${el(`${block("bike")} .scenario__sentence`)}.textContent`)).toContain("20.16 km/h")
    const stage = `${el(`${block("bike")} .scene-view__stage`)}.getBoundingClientRect().height`
    const inline = await page.evaluate(stage, decodeNumber)
    await page.evaluate(`${el(`${block("bike")} [data-action="expand"]`)}.click()`)
    await until(page, `${el(block("bike"))}.dataset.expanded === "true" && ${stage} > ${inline}`, "expanded inline")
    expect(await page.evaluate(`${el(`${block("bike")} [data-action="expand"]`)}.getAttribute("aria-expanded")`)).toBe("true")
    expect(await segments(page)).toEqual(["text", "block:bike", "text"])
    await page.evaluate(`${el(block("bike"))}.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))`)
    await until(page, `!${el(block("bike"))}.dataset.expanded && document.activeElement === ${el(`${block("bike")} [data-action="expand"]`)}`, "collapsed with focus restored")
    expect(await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.interrupt').length`, decodeNumber)).toBe(0)
    const before = await page.evaluate(requests, decodeNumber)

    await page.evaluate(`${el(`${block("bike")} [data-input="gear"] [data-value="7"]`)}.click()`)
    await until(page, `${output("bike", "speed")} !== '20.16 km/h'`, "speed after gear 7")
    expect(await page.evaluate(`${el(`${block("bike")} .scenario__sentence`)}.textContent.includes(${output("bike", "speed")})`)).toBe(true)
    await setNumber(page, `${block("bike")} [data-input="cadence"] input[type=number]`, 90)
    expect(await page.evaluate(`${el(`${block("bike")} [data-input="cadence"] input[type=range]`)}.value`)).toBe("90")

    const canvas = `${el(`${block("bike")} canvas`)}.getBoundingClientRect()`
    await page.evaluate(`${el(`${block("bike")} canvas`)}.scrollIntoView({ block: "center", behavior: "instant" })`)
    const box = await page.evaluate(`(() => { const r = ${canvas}; return [r.left, r.top, r.width, r.height] })()`, decodeArray(decodeNumber))
    await click(page, box[0]! + 6, box[1]! + 6)
    expect(await page.evaluate(`document.querySelectorAll('${block("bike")} .scene-view__part[aria-pressed="true"]').length`)).toBe(0)
    const hit = await page.evaluate(`(async () => {
      const canvas = ${el(`${block("bike")} canvas`)}, r = canvas.getBoundingClientRect()
      for (let y = 0.2; y < 0.9; y += 0.05) for (let x = 0.15; x < 0.9; x += 0.05) {
        const at = { clientX: r.left + r.width * x, clientY: r.top + r.height * y, pointerId: 9, bubbles: true, button: 0 }
        canvas.dispatchEvent(new PointerEvent('pointerdown', at)); canvas.dispatchEvent(new PointerEvent('pointerup', at))
        const chosen = document.querySelector('${block("bike")} .scene-view__part[aria-pressed="true"]')
        if (chosen) return chosen.textContent
      }
      return ''
    })()`, decodeString)
    expect(["Frame", "Wheels", "Drivetrain", "Brakes", "Cockpit"]).toContain(hit)
    await until(page, `!!${el(`${block("bike")} .scene-view__label[data-label]`)}`, "selected callout")

    await page.evaluate(`[...document.querySelectorAll('${block("bike")} .scene-view__part')].find(b => b.textContent === 'Drivetrain').click()`)
    await page.evaluate(`[...document.querySelectorAll('${block("bike")} .scene-view__detail button')].find(b => b.textContent === 'Isolate').click()`)
    await until(page, `${el(`${block("bike")} .scene-view__detail`)}.textContent.includes('Showing the selected part only')`, "isolated")
    const exploded = `${block("bike")} .scene-view__explode input[type=range]`
    const signature = `${el(`${block("bike")} .scene-view__label[data-label]`)}.style.transform`
    await page.evaluate(`(() => { const r = ${el(exploded)}; r.value = 100; r.dispatchEvent(new Event('input', {bubbles:true})) })()`)
    const apart = await page.evaluate(signature, decodeString)
    await capture(page, "bicycle-exploded")
    await page.evaluate(`(() => { const r = ${el(exploded)}; r.value = 0; r.dispatchEvent(new Event('input', {bubbles:true})) })()`)
    expect(await page.evaluate(signature, decodeString)).not.toBe(apart)
    expect(await page.evaluate(`${el(`${block("bike")} .scene-view__part[aria-pressed="true"]`)}.textContent`)).toBe("Drivetrain")
    await page.evaluate(`[...document.querySelectorAll('${block("bike")} .scene-view__detail button')].find(b => b.textContent === 'Show all').click()`)

    const yaw = `${el(`${block("bike")} canvas`)}.dataset.yaw`
    const start = await page.evaluate(yaw, decodeString)
    await page.evaluate(`${el(`${block("bike")} canvas`)}.scrollIntoView({ block: "center", behavior: "instant" })`)
    await until(page, `(r => document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2) === ${el(`${block("bike")} canvas`)})(${canvas})`, "canvas under the pointer")
    const now = await page.evaluate(`(() => { const r = ${canvas}; return [r.left, r.top, r.width, r.height] })()`, decodeArray(decodeNumber))
    await drag(page, [now[0]! + now[2]! / 2, now[1]! + now[3]! / 2], [now[0]! + now[2]! / 2 + 120, now[1]! + now[3]! / 2 + 30])
    expect(await page.evaluate(yaw, decodeString)).not.toBe(start)
    await page.evaluate(`${el(`${block("bike")} [aria-label="Reset camera"]`)}.click()`)
    expect(await page.evaluate(yaw, decodeString)).toBe(start)
    expect(await operationsSince(page, before)).toBe("[]")
    expect(await page.evaluate(privileged, decodeNumber)).toBe(0)
    await capture(page, "bicycle")
  } finally { await page.close() }
}, 240_000)

test("CPU cooler: five parts, preset blend, time scrubber and separation that never changes the numbers", async () => {
  const page = await open()
  try {
    await stream(page, await corpus("cooler"), 61)
    await until(page, `Number(${el(`${block("cooler")} canvas`)}?.dataset.triangles) > 0`, "cooler scene")
    expect(await page.evaluate(`document.querySelectorAll('${block("cooler")} .scene-view__part').length`)).toBe(5)
    expect(await page.evaluate(output("cooler", "temp"))).toBe("60.5 °C")
    const preset = (name: string) => page.evaluate(`[...document.querySelectorAll('${block("cooler")} [data-input="workload"] .scenario__presets button')].find(b => b.textContent === '${name}').click()`)
    await preset("Idle")
    await until(page, `${output("cooler", "temp")} === '33.7 °C'`, "idle")
    await preset("Stress test")
    await until(page, `${output("cooler", "temp")} === '68.2 °C'`, "stress")
    await preset("Build")
    await until(page, `${output("cooler", "temp")} === '60.5 °C'`, "build")
    await page.evaluate(`(() => { const r = ${el(`${block("cooler")} [data-input="workload"] input[type=range]`)}; r.value = 0.5; r.dispatchEvent(new Event('input', {bubbles:true})); r.dispatchEvent(new Event('change', {bubbles:true})) })()`)
    await until(page, `${el(`${block("cooler")} [data-input="power"] input[type=number]`)}.value === '36' && ${el(`${block("cooler")} [data-input="fan"] input[type=number]`)}.value === '43'`, "interpolated inputs")
    expect(await page.evaluate(output("cooler", "temp"))).toBe("49.4 °C")
    await preset("Build")
    const scrubber = `${block("cooler")} .scenario__chart svg`
    await page.evaluate(`${el(scrubber)}.focus()`)
    await page.pressKey("Home", "Home", 36)
    await until(page, `${output("cooler", "temp")} === '24.0 °C'`, "0 s")
    await setNumber(page, `${block("cooler")} [data-input="time"] input[type=number]`, 60)
    await until(page, `${output("cooler", "temp")} === '60.5 °C' && ${el(`${block("cooler")} .scenario__chart svg`)}.getAttribute('aria-valuenow') === '60'`, "60 s")
    for (const value of [0, 37, 100]) {
      await page.evaluate(`(() => { const r = ${el(`${block("cooler")} .scene-view__explode input[type=range]`)}; r.value = ${value}; r.dispatchEvent(new Event('input', {bubbles:true})) })()`)
      expect(await page.evaluate(output("cooler", "temp"))).toBe("60.5 °C")
    }
    const role = (name: string) => `(() => { const probe = document.createElement('span'); probe.dataset.cursor = '${name}'; document.body.append(probe); const value = getComputedStyle(probe).cursor; probe.remove(); return value })()`
    const cursorOf = (selector: string) => `getComputedStyle(${el(selector)}).cursor`
    expect(await page.evaluate(cursorOf(`${block("cooler")} canvas`), decodeString)).toBe(await page.evaluate(role("pan"), decodeString))
    expect(await page.evaluate(cursorOf(`${block("cooler")} .scenario__chart svg`), decodeString)).toBe(await page.evaluate(role("resize-x"), decodeString))
    expect(await page.evaluate(cursorOf(`${block("cooler")} .scene-view__part`), decodeString)).toBe(await page.evaluate(role("action"), decodeString))
    await capture(page, "cooler")
  } finally { await page.close() }
}, 240_000)

test("queue simulator: burst backlog, latency and overload from the shared fixture, with no runtime operation", async () => {
  const page = await open()
  try {
    await stream(page, await corpus("queue"), 53)
    await until(page, `${output("queue", "capacity")} === '80 items/s'`, "queue capacity")
    expect(await page.evaluate(output("queue", "peak"))).toBe("1,200 items")
    expect(await page.evaluate(output("queue", "latency"))).toBe("15,050 ms")
    expect(await page.evaluate(output("queue", "clear"))).toBe("90 s")
    expect(await page.evaluate(`${el(block("queue"))}.textContent`)).toContain("not observed telemetry")
    await setNumber(page, `${block("queue")} [data-input="base"] input[type=number]`, 100)
    await until(page, `${output("queue", "clear")} === 'unavailable'`, "overload has no clearing time")
    expect(await page.evaluate(`${el(block("queue"))}.textContent`)).toContain("no steady-state latency")
    await setNumber(page, `${block("queue")} [data-input="base"] input[type=number]`, 60)
    await until(page, `${output("queue", "clear")} === '90 s'`, "drains again")
    const before = await page.evaluate(requests, decodeNumber)
    for (let i = 0; i < 100; i++) await page.evaluate(`(() => { const r = ${el(`${block("queue")} [data-input="workers"] input[type=range]`)}; r.value = ${4 + (i % 3)}; r.dispatchEvent(new Event('input', {bubbles:true})) })()`)
    await setNumber(page, `${block("queue")} [data-input="workers"] input[type=number]`, 6)
    await until(page, `${output("queue", "capacity")} === '120 items/s' && ${output("queue", "peak")} === '0 items' && ${output("queue", "latency")} === '50 ms'`, "six workers")
    expect(await operationsSince(page, before)).toBe("[]")
    expect(await page.evaluate(privileged, decodeNumber)).toBe(0)
    await capture(page, "queue")
  } finally { await page.close() }
}, 240_000)

test("new subject, text-only and exact code use the same renderer without app changes", async () => {
  const page = await open(390, 844)
  try {
    await stream(page, await corpus("new-subject"), 41)
    await until(page, `${output("paint", "cans")} === '1'`, "paint planner")
    await page.evaluate(`${el(`${block("paint")} [data-input="ceiling"] input`)}.click()`)
    await page.evaluate(`${el(`${block("paint")} [data-input="coats"] [data-value="3"]`)}.click()`)
    await until(page, `${output("paint", "cans")} === '3'`, "paint after ceiling and coats")
    expect(await page.evaluate(`!!${el(`${block("paint")} [data-view="plan"]`)} && !!${el(`${block("paint")} [data-view="brands"]`)}`)).toBe(true)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    await capture(page, "new-subject-phone")
  } finally { await page.close() }
  for (const [name, expected] of [["text-only", "Paris is the capital of France."], ["exact-code", 'println!("hi");']] as const) {
    const plain = await open()
    try {
      await stream(plain, await corpus(name))
      await until(plain, `document.querySelector('[data-message-id="msg_follow"]')?.textContent.includes(${JSON.stringify(expected)})`, name)
      expect(await plain.evaluate(`document.querySelectorAll('[data-message-id="msg_follow"] [data-block], [data-message-id="msg_follow"] .scene-view').length`)).toBe(0)
      if (name === "exact-code") expect(await plain.evaluate(`document.querySelectorAll('[data-message-id="msg_follow"] .transcript-md__code').length`)).toBe(2)
    } finally { await plain.close() }
  }
}, 240_000)

test("streaming: fragments keep one mounted block per id, user edits survive patches, and order is stable after reconnect and reload", async () => {
  const page = await open()
  try {
    const text = await corpus("streaming")
    const cut = text.indexOf('{"v":2,"op":"patch"')
    const head = text.slice(0, cut)
    for (let at = 0; at < head.length; at += 7) await page.evaluate(`transcriptDelta(${JSON.stringify(head.slice(at, at + 7))})`)
    await until(page, `!!${el(`${block("gearbox")} canvas`)} && !!${el(`${block("ratio")} [data-output="out"]`)}`, "first blocks")
    await page.evaluate(`window.gearbox = ${el(block("gearbox"))}; window.ratio = ${el(block("ratio"))}`)
    await page.evaluate(`(() => { const r = ${el(`${block("gearbox")} .scene-view__explode input[type=range]`)}; r.value = 40; r.dispatchEvent(new Event('input', {bubbles:true})) })()`)
    await setNumber(page, `${block("ratio")} [data-input="rpm"] input[type=number]`, 2000)
    await until(page, `${output("ratio", "out")} === '1,000 rpm'`, "user value")
    const rest = text.slice(cut)
    for (let at = 0; at < rest.length; at += 5) await page.evaluate(`transcriptDelta(${JSON.stringify(rest.slice(at, at + 5))})`)
    await until(page, `${el(block("ratio"))}?.dataset.revision === '2' && ${el(block("ratio"))}?.dataset.state === 'final'`, "patched and final")
    expect(await page.evaluate(`window.gearbox === ${el(block("gearbox"))} && window.ratio === ${el(block("ratio"))}`)).toBe(true)
    expect(await page.evaluate(`${el(`${block("ratio")} h3`)}.textContent`)).toBe("Output speed (half)")
    expect(await page.evaluate(output("ratio", "out"))).toBe("1,000 rpm")
    expect(await page.evaluate(`${el(`${block("gearbox")} .scene-view__explode input[type=range]`)}.value`)).toBe("40")
    const order = ["text", "block:gearbox", "text", "block:ratio", "text"]
    expect(await segments(page)).toEqual(order)
    expect(await page.evaluate(`document.querySelectorAll('[data-block="ratio"]').length + document.querySelectorAll('[data-block="gearbox"]').length`)).toBe(2)
    await page.evaluate(`window.remoteDisconnect()`)
    await until(page, `!!${el(block("ratio"))}`, "after reconnect")
    expect(await segments(page)).toEqual(order)
    const message = `{ id:'msg_follow', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(text)} }], time:{ created: 9100, completed: 9200 } }`
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`, "reloaded composer")
    await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: 9000} }, ${message}], [], false)`)
    await until(page, `!!${el(block("ratio"))}`, "after reload")
    expect(await segments(page)).toEqual(order)
    expect(await page.evaluate(output("ratio", "out"))).toBe("1,000 rpm")
  } finally { await page.close() }
}, 240_000)

const completed = async (page: Page, name: string, id: string) => {
  const message = `{ id:'${id}', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(await corpus(name))} }], time:{ created: 9100, completed: 9200 } }`
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: 9000} }, ${message}], [], false)`)
}
const tab = (page: Page, name: string) => page.evaluate(waitFor(`[...document.querySelectorAll('.atelier-tabs [role=tab]')].find(t => t.textContent.trim().toLowerCase() === '${name}')`, "tab => { tab.click(); return true }", `${name} tab`))
const typeDraft = (page: Page, text: string) => page.evaluate(`(() => { const input = ${editor}; input.focus(); document.execCommand('insertText', false, ${JSON.stringify(text)}) })()`)

test("cross-view: Board and Timeline show the same part, live and saved values; Focus keeps draft and camera; restoring a snapshot appends a new revision and keeps history", async () => {
  const page = await open()
  try {
    await completed(page, "cooler", "msg_cross_view")
    await until(page, `Number(${el(`${block("cooler")} canvas`)}?.dataset.triangles) > 0`, "cooler scene")
    await page.evaluate(`${el(`${block("cooler")} .scene-view__part[data-part="plate"]`)}.click()`)
    await setNumber(page, `${block("cooler")} [data-input="power"] input[type=number]`, 80)
    await setNumber(page, `${block("cooler")} [data-input="fan"] input[type=number]`, 75)
    await until(page, `${output("cooler", "temp")} === '65.8 °C'`, "80 W at 75 %")
    await page.evaluate(`[...document.querySelectorAll('${block("cooler")} .scenario__actions button')].find(b => b.textContent === 'Save scenario').click()`)
    const canvas = `${block("cooler")} canvas`
    const x = await page.evaluate(`(r => r.x + r.width / 2)(${el(canvas)}.getBoundingClientRect())`, decodeNumber)
    const y = await page.evaluate(`(r => r.y + r.height / 2)(${el(canvas)}.getBoundingClientRect())`, decodeNumber)
    await drag(page, [x, y], [x + 120, y + 20])
    const yaw = await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)
    await typeDraft(page, "Why does this run hot?")

    await tab(page, "board")
    await until(page, `!!${el(`.board-sheet [data-answer-summary="cooler"]`)}`, "board summary")
    const summary = (part: string) => `${el(`.board-sheet [data-answer-summary="cooler"] ${part}`)}?.textContent`
    expect(await page.evaluate(summary("[data-summary-part]"))).toBe("Cold plate")
    expect(await page.evaluate(summary("[data-summary-reading]"))).toBe("CPU temperature 65.8 °C")
    expect(await page.evaluate(`document.querySelector('.board-sheet[data-kind="agent"] .board-sheet__summary').textContent.includes('"v":2')`)).toBe(false)

    await tab(page, "focus")
    await until(page, `!!${el(`${block("cooler")} [data-output="temp"]`)}`, "focus again")
    const preset = (name: string) => page.evaluate(`[...document.querySelectorAll('${block("cooler")} [data-input="workload"] .scenario__presets button')].find(b => b.textContent === '${name}').click()`)
    await preset("Stress test")
    await until(page, `${output("cooler", "temp")} === '68.2 °C'`, "stress live")

    await tab(page, "timeline")
    await until(page, `!!${el(`[data-answer-trail="cooler"]`)}`, "timeline trail")
    const trail = (part: string) => `${el(`[data-answer-trail="cooler"] ${part}`)}?.textContent`
    expect(await page.evaluate(trail("[data-trail-live]"))).toContain("68.2 °C")
    expect(await page.evaluate(trail(`[data-trail-saved]:nth-child(1)`))).toContain("65.8 °C")
    await page.evaluate(`${el(`[data-answer-trail="cooler"] [data-trail-saved]:nth-child(1) [data-action="compare"]`)}.click()`)
    await until(page, `${trail("[data-trail-compare]")}?.includes('−2.4 °C') === true`, "compare saved with live")
    expect(await page.evaluate(trail("[data-trail-live]"))).toContain("68.2 °C")
    await page.evaluate(`${el(`[data-answer-trail="cooler"] [data-trail-saved]:nth-child(1) [data-action="restore"]`)}.click()`)
    await until(page, `${trail("[data-trail-live]")}?.includes('65.8 °C') === true`, "restored snapshot")
    expect(await page.evaluate(`document.querySelectorAll('[data-answer-trail="cooler"] [data-trail-saved]').length`)).toBe(2)
    expect(await page.evaluate(trail(`[data-trail-saved]:nth-child(1) span`))).toBe("Scenario 1 · CPU temperature 65.8 °C · revision 1")
    expect(await page.evaluate(trail(`[data-trail-count]`))).toBe("2 snapshots")

    await tab(page, "focus")
    await until(page, `!!${el(`${block("cooler")} [data-output="temp"]`)}`, "focus restored")
    expect(await page.evaluate(output("cooler", "temp"))).toBe("65.8 °C")
    expect(await page.evaluate(`${el(`${block("cooler")} .scene-view__part[data-part="plate"]`)}.getAttribute('aria-pressed')`)).toBe("true")
    expect(await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)).toBe(yaw)
    expect(await page.evaluate(`${editor}.value ?? ${editor}.textContent`)).toContain("Why does this run hot?")
    expect(await page.evaluate(`document.querySelectorAll('${block("cooler")} [data-saved]').length`)).toBe(2)
    await capture(page, "cross-view")
  } finally { await page.close() }
}, 240_000)

test("context chips: the selected part and scenario are attached without restating them and Send includes exactly the preview", async () => {
  const page = await open()
  try {
    await completed(page, "cooler", "msg_chips")
    await until(page, `Number(${el(`${block("cooler")} canvas`)}?.dataset.triangles) > 0`, "cooler scene")
    await page.evaluate(`${el(`${block("cooler")} .scene-view__part[data-part="plate"]`)}.click()`)
    await until(page, `!!${el(`${block("cooler")} [data-ask="part"]`)}`, "ask about part")
    await page.evaluate(`${el(`${block("cooler")} [data-ask="part"]`)}.click()`)
    await page.evaluate(`${el(`${block("cooler")} [data-ask="scenario"]`)}.click()`)
    await until(page, `document.querySelectorAll('.composer__attachments [data-answer-chip]').length === 2`, "two chips")
    const preview = await page.evaluate(`${el(".answer-context__preview pre")}.textContent`, decodeString)
    expect(preview).toContain("Cold plate")
    expect(preview).toContain("CPU temperature 60.5 °C")
    await page.evaluate(`${el(`.composer__attachments [data-answer-chip="scenario"] [data-action="remove"]`)}.click()`)
    await until(page, `document.querySelectorAll('.composer__attachments [data-answer-chip]').length === 1`, "one chip")
    const shown = await page.evaluate(`${el(".answer-context__preview pre")}.textContent`, decodeString)
    expect(shown).not.toContain("CPU temperature 60.5 °C")
    await typeDraft(page, "Why is this the hottest part?")
    const before = await page.evaluate(`window.requestLog.length`, decodeNumber)
    await page.evaluate(`${editor}.focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await until(page, `window.requestLog.slice(${before}).some(entry => entry.operation === 'session.prompt')`, "prompt sent")
    const sent = await page.evaluate(`JSON.stringify(window.requestLog.slice(${before}).find(entry => entry.operation === 'session.prompt').input)`, decodeString)
    expect(sent).toContain("Why is this the hottest part?")
    expect(sent).toContain(JSON.stringify(shown).slice(1, -1))
    await until(page, `document.querySelectorAll('.composer__attachments [data-answer-chip]').length === 0`, "chips cleared after send")
  } finally { await page.close() }
}, 240_000)

test("companion link: #answer= opens the exact block in Focus, clears the fragment and refuses unknown devices, Sessions and blocks", async () => {
  const page = await open()
  try {
    await completed(page, "cooler", "msg_link")
    await until(page, `!!${el(block("cooler"))}`, "linked answer")
    await tab(page, "board")
    await until(page, boardShown("cooler"), "board shown")
    const session = await page.evaluate(`window.providerAuthState().activeSessionID`, decodeString)
    const link = (...segments: readonly string[]) => page.evaluate(`window.location.hash = ${JSON.stringify(`#answer=${segments.map(encodeURIComponent).join("/")}`)}`)
    const notice = `[...document.querySelectorAll('.notice-strip')].map(n => n.textContent).join(' | ')`

    await link("dev_studio", session, "msg_link", "0", "cooler")
    await until(page, `!!${el(`[data-message-id="msg_link"] ${block("cooler")}[data-linked]`)}`, "linked block")
    expect(await page.evaluate(`${el('.atelier-tabs [aria-selected="true"]')}.textContent.trim().toLowerCase()`)).toBe("focus")
    await until(page, `(r => r.top >= 0 && r.top < window.innerHeight)(${el(block("cooler"))}.getBoundingClientRect())`, "block in view")
    expect(await page.evaluate(`document.activeElement === ${el(block("cooler"))}`)).toBe(true)
    expect(await page.evaluate(`window.location.hash`)).toBe("")

    await link("dev_studio", session, "msg_link", "0", "missing")
    await until(page, `${notice}.includes('This answer is not available on this device')`, "unknown block notice")
    expect(await page.evaluate(`window.location.hash`)).toBe("")

    const before = await page.evaluate(`window.remoteDeviceRequests.length`, decodeNumber)
    await link("dev_unlisted", session, "msg_link", "0", "cooler")
    await until(page, `document.body.textContent.includes('The machine for this Session is unavailable to this account.')`, "unknown device error")
    expect(await page.evaluate(`window.remoteDeviceRequests.slice(${before}).some(r => r.deviceID === 'dev_unlisted')`)).toBe(false)
    expect(await page.evaluate(`window.providerAuthState().activeDeviceID`)).toBe("dev_studio")
    expect(await page.evaluate(`!!${el(`${block("cooler")}[data-linked]`)} && ${el(block("cooler"))}.checkVisibility()`)).toBe(false)
  } finally { await page.close() }
}, 240_000)

test("companion link: a Session the runtime refuses shows its factual error and opens nothing", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.setReducedMotion(true)
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light&childTranscript=failed`)
    await until(page, `!!${editor}`, "composer")
    await completed(page, "cooler", "msg_refused")
    await until(page, `!!${el(block("cooler"))}`, "answer")
    await page.evaluate(`window.location.hash = ${JSON.stringify(`#answer=dev_studio/ses_child/msg_refused/0/cooler`)}`)
    await until(page, `window.childSnapshotReads.some(read => read.sessionID === 'ses_child')`, "runtime asked for the Session")
    await until(page, `document.body.textContent.includes('Conversation unavailable') && document.body.textContent.includes('Child snapshots are unavailable on this connector.')`, "runtime refusal shown")
    expect(await page.evaluate(`window.location.hash`)).toBe("")
    expect(await page.evaluate(`!!document.querySelector('[data-linked]')`)).toBe(false)
    expect(await page.evaluate(`[...document.querySelectorAll('${block("cooler")}')].some(node => node.checkVisibility())`)).toBe(false)
  } finally { await page.close() }
}, 240_000)

test("companion link: a fresh tab reads the fragment at startup, clears it and reports an answer the Session does not hold", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.setReducedMotion(true)
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=board&theme=light#answer=dev_studio/ses_fixture/msg_absent/0/cooler`)
    await until(page, `!!${editor}`, "composer")
    await until(page, `[...document.querySelectorAll('.notice-strip')].some(n => n.textContent.includes('This answer is not available on this device'))`, "startup notice")
    expect(await page.evaluate(`window.location.hash`)).toBe("")
    expect(await page.evaluate(`window.providerAuthState().activeSessionID + '@' + window.providerAuthState().activeDeviceID`)).toBe("ses_fixture@dev_studio")
    expect(await page.evaluate(`!!document.querySelector('[data-linked]')`)).toBe(false)
  } finally { await page.close() }
}, 240_000)

const numberInput = (id: string, input: string) => `${block(id)} [data-input="${input}"] input[type=number]`
const rangeInput = (id: string, input: string) => `${block(id)} [data-input="${input}"] input[type=range]`
const valueOf = (page: Page, selector: string) => page.evaluate(`${el(selector)}.value`, decodeString)

test("release gate L61: every slider pairs with precise numeric entry that shows the snapped, clamped effective value", async () => {
  const page = await open()
  try {
    await completed(page, "bicycle", "msg_numeric")
    await until(page, `!!${el(numberInput("bike", "front-teeth"))}`, "bicycle controls")
    expect(await page.evaluate(`[${el(numberInput("bike", "wheel"))}.min, ${el(numberInput("bike", "wheel"))}.max, ${el(numberInput("bike", "wheel"))}.step].join(' ')`)).toBe("1.9 2.3 0.01")
    expect(await page.evaluate(`${el(numberInput("bike", "wheel"))}.getAttribute('aria-label')`)).toBe("Wheel circumference in m")

    await setNumber(page, numberInput("bike", "front-teeth"), 41.6)
    expect(await valueOf(page, numberInput("bike", "front-teeth"))).toBe("42")
    expect(await valueOf(page, rangeInput("bike", "front-teeth"))).toBe("42")

    await setNumber(page, numberInput("bike", "wheel"), 2.074)
    await until(page, `${el(rangeInput("bike", "wheel"))}.value === '2.07'`, "wheel snapped")
    expect(await valueOf(page, numberInput("bike", "wheel"))).toBe("2.07")

    await setNumber(page, numberInput("bike", "wheel"), 99)
    await until(page, `${el(rangeInput("bike", "wheel"))}.value === '2.3'`, "wheel clamped")
    expect(await valueOf(page, numberInput("bike", "wheel"))).toBe("2.30")
    await setNumber(page, numberInput("bike", "wheel"), 99)
    expect(await valueOf(page, numberInput("bike", "wheel"))).toBe("2.30")

    await page.evaluate(`${el(rangeInput("bike", "cadence"))}.focus()`)
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    await until(page, `${el(numberInput("bike", "cadence"))}.value === '81'`, "keyboard increment")
    expect(await page.evaluate(`${el(rangeInput("bike", "cadence"))}.getAttribute('aria-valuetext')`)).toBe("81 rpm")
  } finally { await page.close() }
}, 240_000)

const switchSession = (page: Page, sessionID: string) => page.evaluate(`(() => {
  window.history.pushState(window.history.state, '', '/remote/session?session_id=${sessionID}&device_id=dev_studio')
  window.dispatchEvent(new PopStateEvent('popstate', { state: window.history.state }))
})()`)
const storedScopes = `Object.keys(JSON.parse(localStorage.getItem('ycoding.remote.answer-state.v1') ?? '{}'))`

test("release gate L96: selection, saved scenarios and the working draft survive reload and Session switch, carry only compatible controls and are purged when the Session is deleted", async () => {
  const page = await open()
  try {
    const cooler = await corpus("cooler")
    const answer = (text: string) => `{ id:'msg_keep', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(text)} }], time:{ created: 9100, completed: 9200 } }`
    const show = (text: string) => page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: 9000} }, ${answer(text)}], [], false)`)
    await show(cooler)
    await until(page, `!!${el(numberInput("cooler", "power"))}`, "cooler controls")
    await page.evaluate(`${el(`${block("cooler")} .scene-view__part[data-part="plate"]`)}.click()`)
    await setNumber(page, numberInput("cooler", "power"), 80)
    await page.evaluate(`[...document.querySelectorAll('${block("cooler")} .scenario__actions button')].find(b => b.textContent === 'Save scenario').click()`)
    await setNumber(page, numberInput("cooler", "fan"), 75)
    await until(page, `${output("cooler", "temp")} === '65.8 °C'`, "draft applied")
    await until(page, `${storedScopes}.some(key => key.includes('/msg_keep/'))`, "scoped write")
    const scope = await page.evaluate(`${storedScopes}.find(key => key.includes('/msg_keep/'))`, decodeString)
    expect(scope.split("/").map(decodeURIComponent)).toEqual(expect.arrayContaining(["dev_studio", "ses_fixture", "msg_keep", "0", "cooler"]))

    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`, "reloaded")
    await show(cooler)
    await until(page, `${output("cooler", "temp")} === '65.8 °C'`, "draft after reload")
    expect(await valueOf(page, numberInput("cooler", "power"))).toBe("80")
    expect(await page.evaluate(`${el(`${block("cooler")} .scene-view__part[data-part="plate"]`)}.getAttribute('aria-pressed')`)).toBe("true")
    expect(await page.evaluate(`document.querySelectorAll('${block("cooler")} [data-saved]').length`)).toBe(1)

    await switchSession(page, "ses_child")
    await until(page, `window.providerAuthState().activeSessionID === 'ses_child' && !${el(block("cooler"))}`, "other Session")
    await switchSession(page, "ses_fixture")
    await until(page, `window.providerAuthState().activeSessionID === 'ses_fixture' && ${output("cooler", "temp")} === '65.8 °C'`, "back after switch")
    expect(await page.evaluate(`document.querySelectorAll('${block("cooler")} [data-saved]').length`)).toBe(1)

    await show(cooler.replace(/("id":"power"[^}]*"unit":")W(")/, "$1kW$2"))
    await until(page, `${el(numberInput("cooler", "power"))}.value === '60'`, "incompatible power reset")
    expect(await valueOf(page, numberInput("cooler", "fan"))).toBe("75")

    await page.evaluate(`(async () => { const state = await import('/src/remote/ui/intelligent/block-state.ts'); state.updateBlock('user_fixture/dev_studio/ses_other/msg_keep/0/cooler', { values: { fan: 40 } }, true) })()`)
    await until(page, `${storedScopes}.some(key => key.includes('ses_other'))`, "other Session stored")
    await page.evaluate(`window.remoteEmit({ type: 'session.deleted', durable: { aggregateID: 'ses_fixture', seq: 990000, version: 1 }, data: { sessionID: 'ses_fixture' } })`)
    await until(page, `!${storedScopes}.some(key => key.includes('ses_fixture'))`, "purged on delete")
    expect(await page.evaluate(`${storedScopes}.filter(key => key.includes('ses_other')).length`, decodeNumber)).toBe(1)
  } finally { await page.close() }
}, 240_000)

test("release gate §7: 100 slider updates send no relay, RPC or model frame, and 100 open, interact, switch, close cycles keep listeners, canvases, contexts and stored state bounded", async () => {
  const page = await browser.openPage()
  try {
    await page.injectOnNewDocument(`(() => {
      const counts = { ws: 0, fetch: 0, xhr: 0, beacon: 0, listeners: 0 }
      window.__frames = counts
      const send = WebSocket.prototype.send
      WebSocket.prototype.send = function (...args) { counts.ws++; return send.apply(this, args) }
      const xhr = XMLHttpRequest.prototype.send
      XMLHttpRequest.prototype.send = function (...args) { counts.xhr++; return xhr.apply(this, args) }
      const beacon = navigator.sendBeacon?.bind(navigator)
      if (beacon) navigator.sendBeacon = (...args) => { counts.beacon++; return beacon(...args) }
      const add = EventTarget.prototype.addEventListener, remove = EventTarget.prototype.removeEventListener
      const global = target => target === window || target === document || target === document.documentElement || target === document.body
      EventTarget.prototype.addEventListener = function (...args) { if (global(this)) counts.listeners++; return add.apply(this, args) }
      EventTarget.prototype.removeEventListener = function (...args) { if (global(this)) counts.listeners--; return remove.apply(this, args) }
      const registry = new Map(), contexts = new Set()
      const Native = ResizeObserver
      window.ResizeObserver = class extends Native {
        constructor(callback) {
          super(callback)
          const site = (new Error().stack ?? '').split('\\n').filter(line => line.includes('/src/')).slice(0, 3).map(line => line.trim().replace(/^at /, '').replace(/\\?t=\\d+/g, '')).join(' < ')
          registry.set(this, { site, targets: new Set() })
        }
      }
      const live = () => [...registry.values()].flatMap(entry => [...entry.targets].map(target => ({ site: entry.site, target, connected: target.isConnected })))
      const name = target => target.tagName.toLowerCase() + (typeof target.className === 'string' && target.className ? '.' + target.className.split(' ')[0] : '') + (target.dataset?.block ? '[' + target.dataset.block + ']' : '')
      Object.defineProperty(counts, 'observers', { get: () => live().length })
      Object.defineProperty(counts, 'detached', { get: () => live().filter(item => !item.connected).length })
      Object.defineProperty(counts, 'observerSites', { get: () => Object.entries(live().reduce((sum, item) => ({ ...sum, [name(item.target) + ' @ ' + item.site]: (sum[name(item.target) + ' @ ' + item.site] ?? 0) + 1 }), {})).sort(([a], [b]) => a < b ? -1 : 1) })
      Object.defineProperty(counts, 'contexts', { get: () => [...contexts].filter(context => !context.isContextLost()).length })
      const observe = Native.prototype.observe, unobserve = Native.prototype.unobserve, disconnect = Native.prototype.disconnect
      Native.prototype.observe = function (target, ...rest) { registry.get(this)?.targets.add(target); return observe.call(this, target, ...rest) }
      Native.prototype.unobserve = function (target) { registry.get(this)?.targets.delete(target); return unobserve.call(this, target) }
      Native.prototype.disconnect = function () { registry.get(this)?.targets.clear(); return disconnect.call(this) }
      const context = HTMLCanvasElement.prototype.getContext
      HTMLCanvasElement.prototype.getContext = function (kind, ...rest) { const value = context.call(this, kind, ...rest); if (value && kind.startsWith('webgl')) contexts.add(value); return value }
    })()`)
    await page.setViewport(1440, 900)
    await page.setReducedMotion(true)
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light&telemetryConsent=undecided`)
    await until(page, `!!${editor}`, "composer")
    const fetches = `window.requestLog.length`
    await page.evaluate(`(() => { const original = window.fetch; window.fetch = (...args) => { window.__frames.fetch++; return original(...args) } })()`)
    await completed(page, "cooler", "msg_load")
    await until(page, `Number(${el(`${block("cooler")} canvas`)}?.dataset.triangles) > 0`, "cooler scene")

    const frames = `JSON.stringify([window.__frames.ws, window.__frames.fetch, window.__frames.xhr, window.__frames.beacon])`
    const beforeFrames = await page.evaluate(frames, decodeString)
    const beforeRequests = await page.evaluate(requests, decodeNumber)
    const beforeLog = await page.evaluate(fetches, decodeNumber)
    const beforeMutations = await page.evaluate(privileged, decodeNumber)
    await page.evaluate(`(() => {
      const range = ${el(rangeInput("cooler", "power"))}
      for (let i = 0; i < 100; i++) { range.value = String(10 + i); range.dispatchEvent(new Event('input', { bubbles: true })) }
      range.dispatchEvent(new Event('change', { bubbles: true }))
    })()`)
    await until(page, `${el(numberInput("cooler", "power"))}.value === '109'`, "100 updates applied")
    await quiet(page, `JSON.stringify([window.requestLog.length, window.remoteDeviceRequests.length, window.__frames.ws, window.__frames.fetch, window.__frames.xhr, window.__frames.beacon])`)
    expect(await page.evaluate(`window.requestLog.filter(r => r.operation === 'telemetry.append').length`, decodeNumber)).toBe(0)
    expect(await page.evaluate(`window.requestLog.filter(r => r.operation === 'telemetry.consent.get').length`, decodeNumber)).toBeGreaterThan(0)
    expect(await operationsSince(page, beforeRequests)).toBe("[]")
    expect(changes(await page.evaluate(`window.requestLog.slice(${beforeLog}).map(r => r.operation)`, decodeArray(decodeString)))).toEqual([])
    expect(await page.evaluate(`window.__frames.ws`, decodeNumber)).toBe(JSON.parse(beforeFrames)[0])
    expect(await page.evaluate(`window.__frames.xhr + window.__frames.beacon`, decodeNumber)).toBe(JSON.parse(beforeFrames)[2] + JSON.parse(beforeFrames)[3])
    expect(await page.evaluate(privileged, decodeNumber)).toBe(beforeMutations)
    console.log("FRAMES 100 updates", beforeFrames, "->", await page.evaluate(frames, decodeString), "device ops", await page.evaluate(`JSON.stringify(window.remoteDeviceRequests.slice(${beforeRequests}).map(r => r.operation))`, decodeString))

    await completed(page, "queue", "msg_baseline")
    await until(page, `!!${el(block("queue"))}`, "baseline answer")
    const snapshot = `JSON.stringify({ listeners: window.__frames.listeners, observers: window.__frames.observers, detached: window.__frames.detached, sites: window.__frames.observerSites, contexts: window.__frames.contexts, canvases: document.querySelectorAll('canvas').length, nodes: document.getElementsByTagName('*').length, stored: ${storedScopes}.length, ui: JSON.stringify([...document.querySelectorAll('.atelier-tabs [role=tab][aria-selected=true]')].map(t => t.textContent.trim()).concat([...document.querySelectorAll('[data-block]')].map(b => b.dataset.block))) })`
    const cycle = async (index: number) => {
      await completed(page, "cooler", `msg_cycle_${index}`)
      await until(page, `!!${el(numberInput("cooler", "fan"))}`, `open ${index}`)
      await setNumber(page, numberInput("cooler", "fan"), 30 + (index % 60))
      await tab(page, "board")
      await until(page, boardShown("cooler"), `switch ${index}`)
      await tab(page, "focus")
      await completed(page, "queue", "msg_baseline")
      await until(page, `!${el(block("cooler"))} && !!${el(block("queue"))}`, `close ${index}`)
    }
    const configuredCycles = Number(process.env.YCODING_WEB_CYCLES ?? 100)
    const cycles = Number.isInteger(configuredCycles) && configuredCycles > 0 ? configuredCycles : 100
    const warmAt = cycles > 10 ? 10 : Math.max(1, Math.floor(cycles / 2))
    for (let index = 0; index < warmAt; index++) await cycle(index)
    const warm = JSON.parse(await quiet(page, snapshot))
    for (let index = warmAt; index < cycles; index++) await cycle(index)
    const settled = JSON.parse(await quiet(page, snapshot))
    console.log(`CYCLES warm(${warmAt})`, JSON.stringify(warm), `settled(${cycles})`, JSON.stringify(settled))
    expect(settled.ui).toBe(warm.ui)
    expect(settled.detached).toBe(0)
    expect(settled.sites).toEqual(warm.sites)
    expect(settled.canvases).toBe(0)
    expect(settled.contexts).toBeLessThanOrEqual(Math.max(warm.contexts, 1))
    const released = performance.now() + 25_000
    while (await page.evaluate(`window.__frames.contexts`, decodeNumber) > 0 && performance.now() < released) await Bun.sleep(250)
    expect(await page.evaluate(`window.__frames.contexts`, decodeNumber)).toBe(0)
    expect(settled.listeners).toBeLessThanOrEqual(warm.listeners + 2)
    expect(settled.observers).toBeLessThanOrEqual(warm.observers)
    expect(settled.nodes).toBeLessThanOrEqual(warm.nodes * 1.05)
    expect(settled.stored).toBeLessThanOrEqual(48)
  } finally { await page.close() }
}, 300_000)
