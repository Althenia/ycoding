import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4761
const url = `http://127.0.0.1:${port}/verify/remote.html`
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "--no-install", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore" })
  for (let i = 0; i < 100; i++) {
    if (await fetch(url).then(response => response.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1363, 936)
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
    if (steady >= 10) return
    await Bun.sleep(25)
  }
  throw new Error("Timed out waiting for background requests to settle")
}
const sceneOnlyBicycle = async () => {
  const raw = await Bun.file(`${import.meta.dir}/../../schema/tests/fixtures/ui-v2/bicycle.md`).text()
  const match = raw.match(/```ycoding-ui\n([\s\S]*?)\n```/)
  if (!match) throw new Error("Missing bicycle ycoding-ui block")
  const spec = decodeRecord(JSON.parse(match[1]!))
  const views = Array.isArray(spec.views) ? spec.views : []
  const sceneView = views.find(view => typeof view === "object" && view !== null && "type" in view && view.type === "scene")
  const minimal = {
    v: spec.v,
    op: "create",
    id: "asm-bike",
    kind: "assembly",
    layout: "wide",
    title: "Bicycle assembly",
    fallback: spec.fallback,
    scene: spec.scene,
    views: sceneView ? [sceneView] : [],
  }
  return `Here is the assembly.\n\n\`\`\`ycoding-ui\n${JSON.stringify(minimal)}\n\`\`\`\n`
}
const secondAssembly = () => {
  const minimal = {
    v: 2,
    op: "create",
    id: "asm-camera",
    kind: "assembly",
    layout: "wide",
    title: "Camera assembly",
    fallback: "Body and lens barrel.",
    scene: {
      parts: [
        { id: "housing", label: "Housing", text: "Main body shell.", shape: { type: "box", size: [1.6, 1.0, 0.8] }, tone: "muted" },
        { id: "barrel", label: "Lens barrel", text: "Optical tube.", shape: { type: "cylinder", radius: 0.35, height: 0.8 }, position: [0, 0, 0.7], rotation: [90, 0, 0], explode: [0, 0, 0.8], tone: "accent", connects: ["housing"] },
      ],
    },
    views: [{ id: "stage", type: "scene", yaw: 30, pitch: 20, selected: "housing" }],
  }
  return `Second assembly.\n\n\`\`\`ycoding-ui\n${JSON.stringify(minimal)}\n\`\`\`\n`
}

const open = async (width = 1363, height = 936, theme: "dark" | "light" = "dark") => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.setReducedMotion(true)
  await page.navigate(`${url}?scenario=connected-evidence-${width >= 1000 ? 1440 : 390}&sessionView=focus&theme=${theme}`)
  await until(page, `!!${el(".composer-resident:not([inert]) .composer__input")}`, "composer")
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me the assembly.', time: {created: 9000} }], [], false)`)
  await quiet(page)
  return page
}

const post = async (page: Page, id: string, markdown: string) => {
  const message = `{ id:'${id}', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(markdown)} }], time:{ created: 9100, completed: 9200 } }`
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me the assembly.', time: {created: 9000} }, ${message}], [], false)`)
  await quiet(page)
}

test("v3 #18 standalone assembly: compact header, stage/inspector split, zoom tools, per-part visibility, detail bar, expand overlay and Escape", async () => {
  for (const theme of ["dark", "light"] as const) {
    const page = await open(1363, 936, theme)
    try {
      await post(page, `msg_asm_${theme}`, await sceneOnlyBicycle())
      const root = `[data-block="asm-bike"]`
      const canvas = `${root} canvas[data-yaw]`
      await until(page, `Number(${el(canvas)}?.dataset.triangles) > 0`, "assembly scene")
      expect(await page.evaluate(`${el(root)}.dataset.assemblyView`, decodeString)).toBe("true")
      expect(await page.evaluate(`${el(root)}.querySelector('.intelligent-block__provenance') === null`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`${el(root)}.querySelector('.intelligent-block__panel') === null`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`getComputedStyle(${el(root)}).borderTopLeftRadius`, decodeString)).toBe("20px")
      expect(await page.evaluate(`${el(`${root} .intelligent-block__head`)}.getBoundingClientRect().height`, decodeNumber)).toBeGreaterThanOrEqual(57)
      expect(await page.evaluate(`${el(`${root} .intelligent-block__head`)}.getBoundingClientRect().height`, decodeNumber)).toBeLessThanOrEqual(60)
      expect(await page.evaluate(`!!${el(`${root} .intelligent-block__head [data-action="save"][aria-label="Save this view"]`)}`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`!!${el(`${root} .intelligent-block__head [aria-label="Reset camera"]`)}`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`!!${el(`${root} .intelligent-block__head [data-action="expand"][aria-label="Expand viewer"]`)}`, decodeBoolean)).toBe(true)

      const layout = await page.evaluate(`(() => {
        const l = ${el(`${root} .scene-view__layout`)}
        const stage = ${el(`${root} .scene-view__stage`)}.getBoundingClientRect()
        const insp = ${el(`${root} .scene-view__inspector`)}.getBoundingClientRect()
        const detail = ${el(`${root} .scene-view__detail`)}.getBoundingClientRect()
        const tools = ${el(`${root} .scene-view__camera-tools`)}.getBoundingClientRect()
        const hint = ${el(`${root} .scene-view__hint`)}.getBoundingClientRect()
        return {
          cols: getComputedStyle(l).gridTemplateColumns,
          inspW: Math.round(insp.width),
          detailBelow: detail.top >= stage.bottom - 1 && detail.top >= insp.bottom - 1,
          toolsInside: tools.right <= stage.right + 1 && tools.bottom <= stage.bottom + 1 && tools.left >= hint.right,
          hintText: ${el(`${root} .scene-view__hint`)}.textContent.trim(),
        }
      })()`, decodeRecord)
      expect(decodeString(layout.cols).split(" ")).toHaveLength(2)
      expect(decodeNumber(layout.inspW)).toBe(213)
      expect(decodeBoolean(layout.detailBelow)).toBe(true)
      expect(decodeBoolean(layout.toolsInside)).toBe(true)
      expect(decodeString(layout.hintText)).toBe("Drag to rotate")
      expect(await page.evaluate(`!!${el(`${root} .scene-view__camera-tools [aria-label="Zoom out"]`)} && !!${el(`${root} .scene-view__camera-tools [aria-label="Zoom in"]`)}`, decodeBoolean)).toBe(true)

      const explode = `${root} .scene-view__explode input[type="range"]`
      await page.evaluate(`(() => { const r = ${el(explode)}; r.value = '45'; r.dispatchEvent(new Event('input', { bubbles: true })) })()`)
      await until(page, `${el(`${root} .scene-view__explode-value`)}.textContent.trim() === '45%'`, "explode readout 45%")

      const hideBtn = `${root} .scene-view__visibility[data-part="frame"]`
      expect(await page.evaluate(`${el(hideBtn)}.getAttribute('aria-label')`, decodeString)).toBe("Hide Frame")
      await page.evaluate(`${el(hideBtn)}.click()`)
      await until(page, `${el(hideBtn)}.getAttribute('aria-label') === 'Show Frame'`, "hidden frame toggled")
      expect(await page.evaluate(`${el(`${root} .scene-view__part[data-part="frame"]`)}.hasAttribute('data-hidden')`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`${el(`${root} .scene-view__detail`)}.textContent.includes('Show all')`, decodeBoolean)).toBe(true)

      await page.evaluate(`${el(`${root} .scene-view__part[data-part="drivetrain"]`)}.click()`)
      await until(page, `${el(`${root} .scene-view__detail h4`)}.textContent.trim() === 'Drivetrain'`, "drivetrain detail")
      expect(await page.evaluate(`${el(`${root} .scene-view__detail [data-ask="part"]`)}.textContent.trim()`, decodeString)).toBe("Ask about this")
      expect(await page.evaluate(`${el(`${root} .scene-view__detail [data-ask="part"]`)}.getAttribute('aria-label')`, decodeString)).toBe("Ask about Drivetrain")

      const yaw = await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)
      await page.evaluate(`${el(canvas)}.focus({ preventScroll: true })`)
      await page.pressKey("ArrowRight", "ArrowRight", 39)
      await until(page, `${el(canvas)}.dataset.yaw !== ${JSON.stringify(yaw)}`, "yaw rotated")
      const rotated = await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)

      const expandBtn = el(`${root} [data-action="expand"]`)
      await page.evaluate(`${expandBtn}.focus(); ${expandBtn}.click()`)
      await until(page, `${el(root)}.dataset.expanded === 'true'`, "expanded")
      const expanded = await page.evaluate(`(() => {
        const card = ${el(root)}
        const cs = getComputedStyle(card)
        const insp = ${el(`${root} .scene-view__inspector`)}.getBoundingClientRect()
        return {
          position: cs.position,
          inspW: Math.round(insp.width),
          overflow: document.documentElement.scrollWidth > innerWidth || card.scrollWidth > card.clientWidth,
        }
      })()`, decodeRecord)
      expect(decodeString(expanded.position)).toBe("fixed")
      expect(decodeNumber(expanded.inspW)).toBe(263)
      expect(decodeBoolean(expanded.overflow)).toBe(false)

      await page.pressEscape()
      await until(page, `!${el(root)}.dataset.expanded && document.activeElement === ${expandBtn}`, "collapsed with focus")
      expect(await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)).toBe(rotated)
      await page.evaluate(`${el(`${root} .intelligent-block__head [aria-label="Reset camera"]`)}.click()`)
      await until(page, `${el(canvas)}.dataset.yaw === ${JSON.stringify(yaw)}`, "reset camera yaw restored")
      expect(await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)).toBe(yaw)
    } finally { await page.close() }
  }
}, 90_000)

test("v3 #18 responsive 950x816 and 375x812 + second assembly with distinct IDs and no overflow", async () => {
  for (const [width, height, expectedRadius] of [[950, 816, "20px"], [375, 812, "16px"]] as const) {
    const page = await open(width, height, "dark")
    try {
      await post(page, `msg_cam_${width}`, secondAssembly())
      const root = `[data-block="asm-camera"]`
      await until(page, `Number(${el(`${root} canvas[data-yaw]`)}?.dataset.triangles) > 0`, "camera scene")
      expect(await page.evaluate(`getComputedStyle(${el(root)}).borderTopLeftRadius`, decodeString)).toBe(expectedRadius)
      expect(await page.evaluate(`${el(`${root} .scene-view__part[data-part="housing"]`)}.textContent.trim()`, decodeString)).toBe("Housing")
      expect(await page.evaluate(`${el(`${root} .scene-view__visibility[data-part="barrel"]`)}.getAttribute('aria-label')`, decodeString)).toBe("Hide Lens barrel")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`${el(root)}.scrollWidth <= ${el(root)}.clientWidth`, decodeBoolean)).toBe(true)
      const stacked = await page.evaluate(`(() => {
        const w = ${el(root)}.clientWidth
        const dir = getComputedStyle(${el(`${root} .scene-view__parts-list`)}).flexDirection
        return { w, dir, display: getComputedStyle(${el(`${root} .scene-view__layout`)}).display }
      })()`, decodeRecord)
      if (decodeNumber(stacked.w) <= 640) {
        expect(decodeString(stacked.display)).toBe("block")
        expect(decodeString(stacked.dir)).toBe("row")
      } else {
        expect(decodeString(stacked.display)).toBe("grid")
        expect(decodeString(stacked.dir)).toBe("column")
      }
    } finally { await page.close() }
  }
}, 90_000)
