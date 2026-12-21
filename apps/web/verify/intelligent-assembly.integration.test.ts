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
      expect(await page.evaluate(`${el(explode)}.value`, decodeString)).toBe("0")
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
      const messageHeight = `Math.round(${el(root)}.closest('[data-message-id]').getBoundingClientRect().height)`
      const baseline = await page.evaluate(messageHeight, decodeNumber)
      await page.evaluate(`${expandBtn}.focus(); ${expandBtn}.click()`)
      await until(page, `${el(root)}.dataset.expanded === 'true'`, "expanded")
      const expanded = await page.evaluate(`(() => {
        const card = ${el(root)}
        const cs = getComputedStyle(card)
        const insp = ${el(`${root} .scene-view__inspector`)}.getBoundingClientRect()
        return {
          reachable: (() => {
            const button = ${expandBtn}
            const box = button.getBoundingClientRect()
            return button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
          })(),
          centered: Math.abs(card.getBoundingClientRect().x + card.offsetWidth / 2 - innerWidth / 2) <= 1,
          inspectorGap: Math.round(card.getBoundingClientRect().right - insp.right),
          position: cs.position,
          inspW: Math.round(insp.width),
          overflow: document.documentElement.scrollWidth > innerWidth || card.scrollWidth > card.clientWidth,
        }
      })()`, decodeRecord)
      expect(decodeString(expanded.position)).toBe("fixed")
      expect(decodeBoolean(expanded.reachable)).toBe(true)
      expect(decodeBoolean(expanded.centered)).toBe(true)
      expect(await page.evaluate(messageHeight, decodeNumber)).toBe(baseline)
      expect(decodeNumber(expanded.inspW)).toBe(263)
      expect(decodeNumber(expanded.inspectorGap)).toBe(0)
      expect(decodeBoolean(expanded.overflow)).toBe(false)

      await page.evaluate(`${el(canvas)}.focus({ preventScroll: true })`)
      await page.pressEscape()
      await until(page, `!${el(root)}.dataset.expanded && document.activeElement === ${expandBtn}`, "collapsed with focus")
      expect(await page.evaluate(`${el(`${root} .scene-view__detail h4`)}.textContent.trim()`, decodeString)).toBe("Drivetrain")
      expect(await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)).toBe(rotated)
      await page.evaluate(`${el(`${root} .intelligent-block__head [aria-label="Reset camera"]`)}.click()`)
      await until(page, `${el(canvas)}.dataset.yaw === ${JSON.stringify(yaw)}`, "reset camera yaw restored")
      expect(await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)).toBe(yaw)
      expect(await page.evaluate(`${el(explode)}.value`, decodeString)).toBe("0")
      expect(await page.evaluate(`${el(hideBtn)}.getAttribute('aria-label')`, decodeString)).toBe("Hide Frame")
    } finally { await page.close() }
  }
}, 90_000)

test("v3 #18 responsive 950x816 and 375x812 + second assembly with distinct IDs and no overflow", async () => {
  for (const [width, height, expectedRadius] of [[1363, 936, "20px"], [950, 816, "20px"], [375, 812, "16px"]] as const) {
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
      const expand = el(`${root} [data-action="expand"]`)
      await page.evaluate(`${expand}.focus(); ${expand}.click()`)
      await until(page, `${el(root)}.dataset.expanded === 'true'`, "expanded camera")
      expect(await page.evaluate(`Math.round(${el(root)}.getBoundingClientRect().right - ${el(`${root} .scene-view__inspector`)}.getBoundingClientRect().right)`, decodeNumber)).toBe(0)
      await page.pressEscape()
      await until(page, `!${el(root)}.dataset.expanded && document.activeElement === ${expand}`, "camera closed with focus")
    } finally { await page.close() }
  }
}, 90_000)

const rolloutMarkdown = (people = 50, days = 7) => {
  const spec = {
    v: 2,
    op: "create",
    id: "beta-rollout",
    kind: "simulator",
    title: "Beta invitations",
    fallback: `Invite people evenly to reach ${people} in ${days} days.`,
    inputs: [
      { id: "people", type: "slider", label: "People", min: 10, max: 500, step: 10, default: people },
      { id: "days", type: "slider", label: "Days", min: 1, max: 14, step: 1, default: days },
    ],
    nodes: [
      { id: "per-day", label: "Per day", round: 1, expr: { op: "div", args: [{ ref: "people" }, { ref: "days" }] } },
    ],
    views: [{ id: "out", type: "values", items: ["per-day"] }],
  }
  return `Adjust the rollout schedule.\n\n\`\`\`ycoding-ui\n${JSON.stringify(spec)}\n\`\`\`\n`
}

test("v3 #18 truthful status clears on stream end, Ask about this closes expanded overlay, and expand animates only without reduced motion", async () => {
  const page = await open(1363, 936, "dark")
  try {
    await page.setReducedMotion(false)
    const assemblyText = secondAssembly()
    await page.evaluate(`transcriptDelta(${JSON.stringify(assemblyText)})`)
    const root = `[data-block="asm-camera"]`
    await until(page, `Number(${el(`${root} canvas[data-yaw]`)}?.dataset.triangles) > 0`, "camera ready")
    expect(await page.evaluate(`${el(root)}.textContent.includes('Still arriving')`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`${el(root)}.dataset.arriving ?? ''`, decodeString)).toBe("true")

    await post(page, "msg_follow", assemblyText)
    await until(page, `!${el(root)}.textContent.includes('Still arriving')`, "arriving cleared after stream")
    expect(await page.evaluate(`${el(root)}.dataset.arriving ?? ''`, decodeString)).toBe("")

    const expand = el(`${root} [data-action="expand"]`)
    await page.evaluate(`${expand}.focus(); ${expand}.click()`)
    await until(page, `${el(root)}.dataset.expanded === 'true'`, "expanded animated")
    const anim = await page.evaluate(`(() => {
      const cs = getComputedStyle(${el(root)})
      return { name: cs.animationName, duration: cs.animationDuration }
    })()`, decodeRecord)
    expect(decodeString(anim.name)).toBe("assembly-expand-in")
    expect(decodeString(anim.duration)).toBe("0.39s")

    const askBtn = el(`${root} [data-ask="part"]`)
    await page.evaluate(`${askBtn}.click()`)
    await until(page, `!${el(root)}.dataset.expanded`, "overlay closed on ask")
    expect(await page.evaluate(`!!document.activeElement?.matches('.composer-resident:not([inert]) .composer__input')`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`!!document.querySelector('[data-answer-chip="part"]')`, decodeBoolean)).toBe(true)

    expect(await page.evaluate(`getComputedStyle(${el(root)}).animationName`, decodeString)).toBe("assembly-return-in")
    await page.setReducedMotion(true)
    await page.evaluate(`${expand}.focus(); ${expand}.click()`)
    await until(page, `${el(root)}.dataset.expanded === 'true'`, "expanded reduced motion")
    expect(await page.evaluate(`getComputedStyle(${el(root)}).animationName`, decodeString)).toBe("none")
    await page.pressEscape()
    await until(page, `!${el(root)}.dataset.expanded`, "collapsed reduced motion")
  } finally { await page.close() }
}, 90_000)

test("an interrupted camera update retains the live assembly and draft, retries one snapshot, then reconciles removed parts", async () => {
  const page = await open()
  try {
    const id = "msg_camera"
    const original = secondAssembly()
    const root = '[data-block="asm-camera"]'
    const canvas = root + " canvas[data-yaw]"
    const barrel = root + ' .scene-view__part[data-part="barrel"]'
    const housing = root + ' .scene-view__visibility[data-part="housing"]'
    const ask = root + ' [data-ask="part"]'
    const chip = '[data-answer-chip="part"]'
    const retry = '[data-interrupted-update="true"] [data-action="retry-update"]'
    const count = (operation: string) => page.evaluate(`window.requestLog.filter(row => row.operation === ${JSON.stringify(operation)}).length`, decodeNumber)
    await post(page, id, original)
    await until(page, `Number(${el(canvas)}?.dataset.triangles) > 0`, "camera geometry")
    await page.evaluate(`${el(housing)}.click(); ${el(barrel)}.click(); ${el(canvas)}.focus({preventScroll:true})`)
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    const yaw = await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)
    await page.evaluate(`${el(ask)}.click()`)
    const draft = await page.evaluate(`${el(chip)}.textContent`, decodeString)
    expect(draft).toContain("Lens barrel")
    const update = '```ycoding-ui\n{"v":2,"op":"patch","id":"asm-camera","base":1,"remove":["barrel"],"title":"Body only"'
    await post(page, id, original + update)
    await until(page, `!!${el(retry)}`, "inline recovery")
    const reads = await count("session.snapshot")
    await page.evaluate(`${el(retry)}.click(); ${el(retry)}.click()`)
    await quiet(page)
    expect(await count("session.snapshot")).toBe(reads + 1)
    expect(await page.evaluate(`${el(root)}.dataset.revision`, decodeString)).toBe("1")
    expect(await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)).toBe(yaw)
    expect(await page.evaluate(`${el(barrel)}.getAttribute('aria-pressed')`, decodeString)).toBe("true")
    expect(await page.evaluate(`${el(housing)}.getAttribute('aria-label')`, decodeString)).toBe("Show Housing")
    expect(await page.evaluate(`${el(chip)}.textContent`, decodeString)).toBe(draft)
    expect(await page.evaluate("document.body.innerText", decodeString)).not.toContain('"op":"patch"')
    await post(page, id, original + update + '}\n```\n')
    await until(page, `${el(root)}?.dataset.revision === '2' && !${el(retry)} && !${el(barrel)}`, "valid revision")
    expect(await page.evaluate(`${el(canvas)}.dataset.yaw`, decodeString)).toBe(yaw)
    expect(await page.evaluate(`${el(chip)}.hasAttribute('data-stale')`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`${el(chip)}.textContent`, decodeString)).toContain("Lens barrel")
    expect(await count("session.prompt")).toBe(0)
  } finally { await page.close() }
}, 45_000)

test("v3 #19 rollout bars retain DOM identity and transition smoothly across day changes with no narrow overflow", async () => {
  const page = await open(1363, 936, "dark")
  try {
    await page.setReducedMotion(false)
    await post(page, "msg_rollout", rolloutMarkdown(50, 7))
    const root = `[data-block="beta-rollout"]`
    await until(page, `!!${el(`${root} [data-rollout-day="7"]`)}`, "rollout 7 bars")
    expect(await page.evaluate(`${el(root)}.textContent.includes('Still arriving')`, decodeBoolean)).toBe(false)

    const sampled = await page.evaluate(`(async () => {
      const beforeBars = [...document.querySelectorAll('${root} .rollout-panel__bar')]
      const beforeH = beforeBars.map(bar => bar.querySelector('.rollout-panel__fill').getBoundingClientRect().height)
      const promptsBefore = window.requestLog.filter(entry => /prompt|message|invite/i.test(String(entry.operation ?? ''))).length
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set
      const people = document.querySelector('${root} [data-input="people"] input[type="range"]')
      const days = document.querySelector('${root} [data-input="days"] input[type="range"]')
      setter.call(people, '10')
      people.dispatchEvent(new Event('input', { bubbles: true }))
      setter.call(days, '14')
      days.dispatchEvent(new Event('input', { bubbles: true }))
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      const bars = [...document.querySelectorAll('${root} .rollout-panel__bar')]
      const sameNodes = beforeBars.every((el, index) => bars[index] === el)
      const midH = bars.slice(0, 7).map(bar => bar.querySelector('.rollout-panel__fill').getBoundingClientRect().height)
      const activeHeightTransitions = bars.slice(0, 7).filter(bar => bar.querySelector('.rollout-panel__fill').getAnimations().some(anim => anim instanceof CSSTransition && anim.transitionProperty === 'height')).length
      const fillCS = getComputedStyle(bars[0].querySelector('.rollout-panel__fill'))
      const titles = bars.map(bar => bar.title)
      const promptsAfter = window.requestLog.filter(entry => /prompt|message|invite/i.test(String(entry.operation ?? ''))).length
      return {
        sameNodes,
        beforeH,
        midH,
        activeHeightTransitions,
        transitionProp: fillCS.transitionProperty,
        titles,
        promptsDelta: promptsAfter - promptsBefore,
        summary: document.querySelector('${root} .rollout-panel__summary')?.textContent ?? '',
      }
    })()`, decodeRecord)
    expect(decodeBoolean(sampled.sameNodes)).toBe(true)
    expect(decodeString(sampled.transitionProp)).toContain("height")
    expect(decodeNumber(sampled.activeHeightTransitions)).toBeGreaterThanOrEqual(1)
    expect(decodeNumber(sampled.promptsDelta)).toBe(0)
    expect(decodeString(sampled.summary)).toContain("0–1 people per day")
    expect(decodeString(sampled.summary)).toContain("10 in 14 days")
    const titles = Array.isArray(sampled.titles) ? sampled.titles : []
    expect(titles[0]).toBe("Day 1 · +1 (1 total)")
    expect(titles[9]).toBe("Day 10 · +1 (10 total)")
    expect(titles[10]).toBe("Day 11 · +0 (10 total)")
    expect(titles[13]).toBe("Day 14 · +0 (10 total)")
    await Bun.sleep(320)
    const settled = await page.evaluate(`[...document.querySelectorAll('${root} .rollout-panel__bar')].slice(0, 7).map(bar => bar.querySelector('.rollout-panel__fill').getBoundingClientRect().height)`)
    const beforeH = Array.isArray(sampled.beforeH) ? sampled.beforeH.map(Number) : []
    const midH = Array.isArray(sampled.midH) ? sampled.midH.map(Number) : []
    const settledH = Array.isArray(settled) ? settled.map(Number) : []
    expect(midH[6]).toBeGreaterThan(settledH[6]!)
    expect(midH[6]).toBeLessThan(beforeH[6]!)
    const chart = el(`${root} .rollout-panel__chart`)
    const head = el(`${root} .intelligent-block__head`)
    expect(await page.evaluate(`Math.abs(${chart}.getBoundingClientRect().width - ${head}.getBoundingClientRect().width)`, decodeNumber)).toBeLessThanOrEqual(1)
    await page.setViewport(375, 812)
    await Bun.sleep(300)
    const narrow = await page.evaluate(`(() => {
      const card = ${el(root)}
      const days = [...card.querySelectorAll('.rollout-panel__day')].map(el => el.getBoundingClientRect())
      const overlap = days.some((box, i) => i > 0 && box.left < days[i - 1].right - 0.5)
      return {
        pageOverflow: document.documentElement.scrollWidth > innerWidth,
        cardOverflow: card.scrollWidth > card.clientWidth,
        overlap,
      }
    })()`, decodeRecord)
    expect(decodeBoolean(narrow.pageOverflow)).toBe(false)
    expect(decodeBoolean(narrow.cardOverflow)).toBe(false)
    expect(decodeBoolean(narrow.overlap)).toBe(false)
    await page.evaluate(`${head}.querySelector('[data-action="reset-rollout"]').click()`)
    await until(page, `${el(root)}.querySelector("[data-rollout-cumulative]")?.dataset.rolloutCumulative === "50" && ${chart}.children.length === 7`, "original rollout restored")
    expect(await page.evaluate(`window.requestLog.filter(row => row.operation === "session.prompt").length`, decodeNumber)).toBe(0)
  } finally { await page.close() }
}, 90_000)
