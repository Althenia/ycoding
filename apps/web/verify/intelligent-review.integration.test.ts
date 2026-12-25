import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeNumber, decodeString, launchBrowser, type Page, settled } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4673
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
const editor = el(".composer-resident:not([inert]) .composer__input")
const block = (id: string) => `[data-block="${id}"]`
const output = (id: string, node: string) => `${el(`${block(id)} [data-output="${node}"]`)}?.textContent`
const numberInput = (id: string, input: string) => `${block(id)} [data-input="${input}"] input[type=number]`
const setNumber = (page: Page, selector: string, value: number) => page.evaluate(`(() => {
  const input = ${el(selector)}
  input.focus(); input.value = '${value}'
  input.dispatchEvent(new Event('change', { bubbles: true })); input.blur()
})()`)
const action = (page: Page, scope: string, name: string) => page.evaluate(`[...document.querySelectorAll('${scope} button')].find(b => b.textContent.trim() === '${name}').click()`)
const tab = (page: Page, name: string) => page.evaluate(`[...document.querySelectorAll('.atelier-tabs [role=tab]')].find(t => t.textContent.trim().toLowerCase() === '${name}').click()`)
const text = (selector: string) => `(${el(selector)}?.textContent ?? '')`
const fence = (...records: readonly unknown[]) => ["```ycoding-ui", ...records.map(record => JSON.stringify(record)), "```"].join("\n")
const coolerRecord = async () => JSON.parse((await corpus("cooler")).split("\n").find(line => line.startsWith("{"))!)
const ambient = async (value: number) => {
  const record = await coolerRecord()
  const temp = JSON.stringify(record.nodes.find((node: { id: string }) => node.id === "temp")).replace('"args":[24,', `"args":[${value},`)
  return { v: 2, op: "patch", id: "cooler", base: 1, nodes: [JSON.parse(temp)] }
}

const open = async (extra = "") => {
  const page = await browser.openPage()
  await page.setViewport(1440, 900)
  await page.setReducedMotion(true)
  await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light${extra}`)
  await until(page, `!!${editor}`, "composer")
  return page
}
const show = (page: Page, id: string, body: string) => page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: 9000} }, { id:'${id}', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(body)} }], time:{ created: 9100, completed: 9200 } }], [], false)`)

test("saved results stay frozen with their units and source revision after a formula patch, and the new spec is computed only on request", async () => {
  const page = await open()
  try {
    const cooler = await corpus("cooler")
    await show(page, "msg_frozen", cooler)
    await until(page, `!!${el(numberInput("cooler", "power"))}`, "cooler controls")
    await setNumber(page, numberInput("cooler", "power"), 80)
    await setNumber(page, numberInput("cooler", "fan"), 75)
    await until(page, `${output("cooler", "temp")} === '65.8 °C'`, "80 W at 75 %")
    await action(page, `${block("cooler")} .scenario__actions`, "Save scenario")
    await until(page, `!!${el(`${block("cooler")} .scenario__history li:nth-child(1) [data-saved]`)}`, "saved entry")

    await show(page, "msg_frozen", `${cooler}\n${fence(await ambient(30))}\n`)
    await until(page, `${el(block("cooler"))}?.dataset.revision === '2'`, "revision 2")
    await until(page, `${output("cooler", "temp")} === '71.8 °C'`, "live under revision 2")
    const saved = `${block("cooler")} .scenario__history li:nth-child(1) [data-saved]`
    expect(await page.evaluate(text(saved), decodeString)).toBe("Scenario 1 · CPU temperature 65.8 °C · revision 1")

    await page.evaluate(`${el(saved)}.click()`)
    const viewing = `${block("cooler")} .intelligent-block__viewing`
    await until(page, `!!${el(viewing)}`, "viewing banner")
    const banner = await page.evaluate(text(viewing), decodeString)
    expect(banner).toContain("CPU temperature 65.8 °C")
    expect(banner).toContain("CPU power 80 W")
    expect(banner).toContain("Fan speed 75 %")
    expect(banner).toContain("revision 1")
    expect(banner).not.toContain("71.8")
    expect(await page.evaluate(output("cooler", "temp"), decodeString)).toBe("71.8 °C")
    await action(page, viewing, "Compare with revision 2")
    await until(page, `${text(viewing)}.includes('Same inputs under revision 2: CPU temperature 71.8 °C (+6.0 °C · +9%)')`, "comparison on request")

    await tab(page, "timeline")
    const trail = `[data-answer-trail="cooler"]`
    await until(page, `!!${el(trail)}`, "timeline trail")
    expect(await page.evaluate(text(`${trail} [data-trail-saved]:nth-child(1) span`), decodeString)).toBe("Scenario 1 · CPU temperature 65.8 °C · revision 1")
    expect(await page.evaluate(text(trail), decodeString)).not.toContain("Same inputs")
    await page.evaluate(`${el(`${trail} [data-trail-saved]:nth-child(1) [data-action="compare"]`)}.click()`)
    await until(page, `${text(`${trail} [data-trail-compare]`)} === 'Scenario 1 · revision 1: CPU temperature 65.8 °C · same inputs under revision 2: 71.8 °C (+6.0 °C · +9%)'`, "timeline comparison")
  } finally { await page.close() }
}, 240_000)

const saveRequests = (page: Page) => page.evaluate(`window.requestLog.filter(entry => entry.operation === 'session.scenario.save').length`, decodeNumber)
const savedTexts = (page: Page) => page.evaluate(`[...document.querySelectorAll('${block("cooler")} [data-saved]')].map(item => item.textContent)`, decodeArray(decodeString))

test("Session-held saved scenarios: a refused, unconfirmed or over-count save keeps every earlier snapshot and sends one request per click, and the list survives a reopen", async () => {
  const page = await open()
  try {
    const cooler = await corpus("cooler")
    await show(page, "msg_budget", cooler)
    await until(page, `!!${el(numberInput("cooler", "power"))}`, "cooler controls")
    const actions = `${block("cooler")} .scenario__actions`
    const failure = `${block("cooler")} [data-save-error]`
    const entries = `document.querySelectorAll('${block("cooler")} [data-saved]').length`
    const save = async (message: string) => {
      const before = await saveRequests(page)
      await action(page, actions, "Save scenario")
      await until(page, `${text(failure)} === ${JSON.stringify(message)}`, "refusal shown")
      expect(await saveRequests(page)).toBe(before + 1)
    }

    await setNumber(page, numberInput("cooler", "power"), 31)
    await action(page, actions, "Save scenario")
    await until(page, `${entries} === 1`, "first saved")
    const first = await savedTexts(page)

    await page.evaluate(`window.remoteScenarioFault('failed')`)
    await save("Scenario 2 was not saved: the Session refused it.")
    expect(await page.evaluate(`${el(failure)}.getAttribute('role')`, decodeString)).toBe("alert")
    expect(await savedTexts(page)).toEqual(first)

    await page.evaluate(`window.remoteScenarioFault('unknown')`)
    const unconfirmed = await saveRequests(page)
    await action(page, actions, "Save scenario")
    await until(page, `${text(failure)}.includes('did not confirm')`, "unconfirmed save")
    expect(await saveRequests(page)).toBe(unconfirmed + 1)
    expect(await savedTexts(page)).toEqual(first)

    for (let index = 2; index <= 24; index++) {
      await setNumber(page, numberInput("cooler", "power"), 30 + index)
      await action(page, actions, "Save scenario")
      await until(page, `${entries} === ${index}`, `save ${index}`)
    }
    expect(await page.evaluate(text(`${block("cooler")} .scenario__actions .scenario__note`), decodeString)).toBe("Saved Scenario 24 from revision 1")
    const full = await savedTexts(page)
    expect(full).toHaveLength(24)
    expect(full[0]).toBe(first[0]!)
    await save("Scenario 25 was not saved: this answer already keeps the most saved scenarios the Session allows.")
    expect(await savedTexts(page)).toEqual(full)

    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`, "reopened")
    await show(page, "msg_budget", cooler)
    await until(page, `${entries} === 24`, "snapshots after reopen")
    expect(await savedTexts(page)).toEqual(full)
  } finally { await page.close() }
}, 240_000)

test("Session-held saved scenarios: a save past the byte budget is refused with the Session's reason and leaves the held snapshots unchanged", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.setReducedMotion(true)
    await page.injectOnNewDocument(`(() => {
      const pad = (id, size) => {
        let filler = 0
        const build = () => ({ id, action: 'save', label: 'Held ' + id, revision: 1, created: 1, content: JSON.stringify({ values: { power: 40 }, inputs: [], filler: 'x'.repeat(filler) }) })
        filler = 1000 - JSON.stringify(build()).length + 1
        while (JSON.stringify(build()).length !== size) filler += size - JSON.stringify(build()).length
        return build()
      }
      const held = Array.from({ length: 16 }, (_, index) => pad('scn_held' + String(index + 10), 1000))
      localStorage.setItem('fixture.runtime.scenarios', JSON.stringify({ 'msg_bytes/0/cooler': { messageID: 'msg_bytes', part: 0, blockID: 'cooler', head: 16, current: held.at(-1).id, entries: held } }))
    })()`)
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`, "composer")
    await show(page, "msg_bytes", await corpus("cooler"))
    const entries = `document.querySelectorAll('${block("cooler")} [data-saved]').length`
    await until(page, `${entries} === 16`, "held snapshots listed")
    const held = await savedTexts(page)
    const before = await saveRequests(page)
    await action(page, `${block("cooler")} .scenario__actions`, "Save scenario")
    await until(page, `!!${el(`${block("cooler")} [data-save-error]`)}`, "byte budget refusal")
    expect(await page.evaluate(text(`${block("cooler")} [data-save-error]`), decodeString)).toBe("Scenario 17 was not saved: it does not fit the storage budget for this answer's saved scenarios.")
    expect(await saveRequests(page)).toBe(before + 1)
    expect(await savedTexts(page)).toEqual(held)
    expect(await page.evaluate(entries, decodeNumber)).toBe(16)
  } finally { await page.close() }
}, 240_000)

test("one WebGL renderer per mounted canvas: edits and patches update geometry and materials in place and teardown releases everything", async () => {
  const page = await browser.openPage()
  try {
    await page.injectOnNewDocument(`(() => {
      const live = new Map()
      const gl = { renderers: 0, losses: 0 }
      const sum = key => [...live].filter(entry => !entry[0].isContextLost()).reduce((total, entry) => total + entry[1][key], 0)
      for (const key of ['buffers', 'textures', 'programs', 'vaos']) Object.defineProperty(gl, key, { enumerable: true, get: () => sum(key) })
      window.__gl = gl
      const context = HTMLCanvasElement.prototype.getContext
      HTMLCanvasElement.prototype.getContext = function (kind, ...rest) {
        const value = context.call(this, kind, ...rest)
        if (value && kind.startsWith('webgl') && this.isConnected) gl.renderers++
        if (value && kind.startsWith('webgl') && this.isConnected && !live.has(value)) live.set(value, { buffers: 0, textures: 0, programs: 0, vaos: 0 })
        return value
      }
      const extension = WebGL2RenderingContext.prototype.getExtension
      WebGL2RenderingContext.prototype.getExtension = function (name) {
        const value = extension.call(this, name)
        if (value && name === 'WEBGL_lose_context' && live.has(this) && !value.__counted) {
          const lose = value.loseContext.bind(value)
          value.loseContext = () => { gl.losses++; return lose() }
          value.__counted = true
        }
        return value
      }
      document.addEventListener('webglcontextlost', () => gl.losses++, true)
      const track = (create, remove, key) => {
        const proto = WebGL2RenderingContext.prototype, made = proto[create], gone = proto[remove]
        proto[create] = function (...args) { const value = made.apply(this, args); const counts = live.get(this); if (value && counts) counts[key]++; return value }
        proto[remove] = function (value) { const counts = live.get(this); if (value && counts) counts[key]--; return gone.call(this, value) }
      }
      track('createBuffer', 'deleteBuffer', 'buffers')
      track('createTexture', 'deleteTexture', 'textures')
      track('createProgram', 'deleteProgram', 'programs')
      track('createVertexArray', 'deleteVertexArray', 'vaos')
    })()`)
    await page.setViewport(1440, 900)
    await page.setReducedMotion(true)
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`, "composer")
    const cooler = await corpus("cooler")
    await show(page, "msg_gl", cooler)
    await until(page, `Number(${el(`${block("cooler")} canvas`)}?.dataset.triangles) > 0`, "cooler scene")
    const counts = `JSON.stringify(window.__gl)`
    const first = JSON.parse(await page.evaluate(counts, decodeString))
    expect(first.renderers).toBe(1)
    expect(first.losses).toBe(0)
    const geometries = `${el(`${block("cooler")} canvas`)}.dataset.geometries ?? ''`
    const firstGeometries = await page.evaluate(geometries, decodeString)

    for (let index = 0; index < 40; index++) {
      await setNumber(page, numberInput("cooler", "fan"), 20 + index)
      await until(page, `${el(numberInput("cooler", "fan"))}.value === '${20 + index}'`, `edit ${index}`)
    }
    await page.evaluate(`[...document.querySelectorAll('${block("cooler")} [data-input="workload"] .scenario__presets button')].find(b => b.textContent === 'Stress test').click()`)
    await until(page, `${output("cooler", "temp")} === '68.2 °C'`, "preset")
    const record = await coolerRecord()
    const fan = record.scene.parts.find((part: { id: string }) => part.id === "fan")
    await show(page, "msg_gl", `${cooler}\n${fence({ v: 2, op: "patch", id: "cooler", base: 1, scene: { parts: [{ ...fan, tone: "accent" }] } })}\n`)
    await until(page, `${el(block("cooler"))}?.dataset.revision === '2'`, "material patch")
    await Bun.sleep(300)
    const edited = JSON.parse(await page.evaluate(counts, decodeString))
    console.log("GL first", JSON.stringify(first), "after 40 edits + preset + material patch", JSON.stringify(edited))
    expect(edited.renderers).toBe(1)
    expect(edited.losses).toBe(0)
    expect(edited.buffers).toBe(first.buffers)
    expect(edited.textures).toBe(first.textures)
    expect(edited.vaos).toBe(first.vaos)
    expect(await page.evaluate(geometries, decodeString)).toBe(firstGeometries)
    expect(Number(firstGeometries)).toBeGreaterThan(0)

    await show(page, "msg_gl_other", await corpus("queue"))
    await until(page, `!${el(block("cooler"))} && !!${el(block("queue"))}`, "teardown")
    await settled(async () => JSON.parse(await page.evaluate(counts, decodeString)).losses === 1, () => "the idle renderer was not released")
    const closed = JSON.parse(await page.evaluate(counts, decodeString))
    console.log("GL after teardown", JSON.stringify(closed))
    expect(closed.renderers).toBe(1)
    expect(closed.losses).toBe(1)
    expect(closed.buffers).toBe(0)
    expect(closed.textures).toBe(0)
    expect(closed.vaos).toBe(0)
    expect(closed.programs).toBe(0)
  } finally { await page.close() }
}, 240_000)

const stl = (triangles: readonly (readonly number[])[]) => {
  const bytes = new Uint8Array(84 + triangles.length * 50)
  const view = new DataView(bytes.buffer)
  view.setUint32(80, triangles.length, true)
  triangles.forEach((triangle, index) => triangle.forEach((value, offset) => view.setFloat32(84 + index * 50 + 12 + offset * 4, value, true)))
  return [...bytes]
}

test("mesh shapes resolve through the runtime artifact service: available meshes render, missing and denied ones say why", async () => {
  const page = await open()
  try {
    const record = await coolerRecord()
    const mesh = (id: string, artifact: string) => ({ ...record.scene.parts.find((part: { id: string }) => part.id === id), shape: { type: "mesh", artifact } })
    const parts = record.scene.parts.map((part: { id: string }) => part.id === "plate" ? mesh("plate", "cold-plate") : part.id === "fan" ? mesh("fan", "fan-blade") : part.id === "bracket" ? mesh("bracket", "bracket-mount") : part)
    const tetrahedron = [[0, 0, 0, 40, 0, 0, 0, 4, 0], [0, 0, 0, 0, 4, 0, 0, 0, 40], [0, 0, 0, 0, 0, 40, 40, 0, 0], [40, 0, 0, 0, 0, 40, 0, 4, 0]]
    await page.evaluate(`window.meshArtifacts = { "cold-plate": new Uint8Array(${JSON.stringify(stl(tetrahedron))}), "bracket-mount": "Artifact path is not allowed" }`)
    const before = await page.evaluate(`window.requestLog.length`, decodeNumber)
    await show(page, "msg_mesh", `Here is the cooler.\n${fence({ ...record, scene: { ...record.scene, parts } })}\n`)
    await until(page, `Number(${el(`${block("cooler")} canvas`)}?.dataset.triangles) > 0`, "scene")
    const notices = `[...document.querySelectorAll('${block("cooler")} .scene-view__notice')].map(node => node.textContent)`
    await until(page, `${notices}.length === 2 && !${notices}.some(line => line.includes('loading'))`, "settled mesh notices")
    expect(await page.evaluate(`JSON.stringify(${notices})`, decodeString)).toBe(JSON.stringify([
      "Fan: its mesh artifact fan-blade could not be loaded: Artifact not found.",
      "Mounting bracket: its mesh artifact bracket-mount could not be loaded: Artifact path is not allowed.",
    ]))
    const log = JSON.parse(await page.evaluate(`JSON.stringify(window.requestLog.slice(${before}).filter(r => r.operation.startsWith('session.artifact.')).map(r => [r.operation, r.input]))`, decodeString))
    expect(log.filter((entry: [string, { artifactID: string }]) => entry[0] === "session.artifact.resolve").map((entry: [string, { artifactID: string }]) => entry[1].artifactID).sort()).toEqual(["mesh:bracket-mount", "mesh:cold-plate", "mesh:fan-blade"])
    expect(log.filter((entry: [string, unknown]) => entry[0] === "session.artifact.read")).toEqual([["session.artifact.read", { path: "cold-plate", offset: 0, length: 284, artifactID: "mesh:cold-plate", expectedRevision: "rev_mesh_cold-plate" }]])
    await page.evaluate(`${el(`${block("cooler")} .scene-view__part[data-part="plate"]`)}.click()`)
    await action(page, `${block("cooler")} .scene-view__detail-head`, "Isolate")
    await until(page, `${el(`${block("cooler")} canvas`)}.dataset.triangles === '4'`, "only the four mesh triangles drawn")
  } finally { await page.close() }
}, 240_000)
