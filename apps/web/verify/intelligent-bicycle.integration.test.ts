import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeBoolean, decodeNumber, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4690
const url = `http://127.0.0.1:${port}/verify/remote.html`
const source = Bun.file(`${import.meta.dir}/../../schema/tests/fixtures/ui-v2/bicycle.md`).text()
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
const bike = `[data-block="bike"]`
const canvas = `${bike} canvas`
const pressed = (page: Page) => page.evaluate(`[...document.querySelectorAll('${bike} .scene-view__part[aria-pressed="true"]')].map(button => button.textContent).join(',')`, decodeString)
const output = (name: string) => `${el(`${bike} [data-output="${name}"]`)}?.textContent`

const open = async () => {
  const page = await browser.openPage()
  await page.setViewport(1440, 900)
  await page.setReducedMotion(true)
  await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=dark`)
  await until(page, `!!${el(".composer-resident:not([inert]) .composer__input")}`, "composer")
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: Date.now()} }], [], false)`)
  const text = await source
  for (let at = 0; at < text.length; at += 97) await page.evaluate(`transcriptDelta(${JSON.stringify(text.slice(at, at + 97))})`)
  await until(page, `Number(${el(canvas)}?.dataset.triangles) > 0`, "WebGL triangles")
  await page.evaluate(`(() => {
    const style = document.createElement('style')
    style.textContent = '${bike} .scene-view__label, ${bike} .scene-view__leaders, ${bike} .scene-view__leader, ${bike} .scene-view__camera, ${bike} .scene-view__hint { visibility: hidden !important }'
    document.head.append(style)
    ${el(canvas)}.scrollIntoView({ block: 'center', behavior: 'instant' })
    window.shots = {}
    window.quiet = () => new Promise(resolve => {
      const canvas = ${el(canvas)}
      let last = '', stable = 0
      const tick = () => {
        const rect = canvas.getBoundingClientRect()
        const key = [rect.left, rect.top, rect.width, rect.height, canvas.width, canvas.height, innerWidth, innerHeight, scrollY, canvas.dataset.triangles, canvas.dataset.yaw].join()
        stable = key === last ? stable + 1 : 0
        last = key
        if (stable >= 30) resolve(true)
        else requestAnimationFrame(tick)
      }
      tick()
    })
    window.shoot = async data => {
      const image = new Image()
      image.src = 'data:image/png;base64,' + data
      await image.decode()
      const rect = ${el(canvas)}.getBoundingClientRect()
      const scale = image.width / innerWidth
      const width = Math.round(rect.width * scale), height = Math.round(rect.height * scale)
      const target = document.createElement('canvas')
      target.width = width; target.height = height
      const context = target.getContext('2d', { willReadFrequently: true })
      context.drawImage(image, Math.round(rect.left * scale), Math.round(rect.top * scale), width, height, 0, 0, width, height)
      return context.getImageData(0, 0, width, height)
    }
    window.delta = (a, b) => {
      const box = [Infinity, Infinity, -Infinity, -Infinity], points = []
      for (let i = 0; i < a.data.length; i += 4) {
        const change = Math.abs(a.data[i] - b.data[i]) + Math.abs(a.data[i + 1] - b.data[i + 1]) + Math.abs(a.data[i + 2] - b.data[i + 2])
        if (change < 24) continue
        const x = (i / 4) % a.width, y = Math.floor(i / 4 / a.width)
        box[0] = Math.min(box[0], x); box[1] = Math.min(box[1], y); box[2] = Math.max(box[2], x); box[3] = Math.max(box[3], y)
        points.push([x, y, change])
      }
      return { points, box, area: a.width * a.height, scale: a.width / ${el(canvas)}.getBoundingClientRect().width }
    }
    window.drawn = image => {
      let edges = 0
      for (let i = 0; i + 4 < image.data.length; i += 4) {
        if (Math.abs(image.data[i] - image.data[i + 4]) + Math.abs(image.data[i + 1] - image.data[i + 5]) + Math.abs(image.data[i + 2] - image.data[i + 6]) > 24) edges++
      }
      return edges
    }
    window.silhouette = (reference, names) => {
      const width = reference.width
      const mask = new Uint8Array(width * reference.height)
      for (const name of names) {
        const image = window.shots[name]
        for (let i = 0; i < mask.length; i++) {
          const j = i * 4
          if (Math.abs(image.data[j] - reference.data[j]) + Math.abs(image.data[j + 1] - reference.data[j + 1]) + Math.abs(image.data[j + 2] - reference.data[j + 2]) > 12) mask[i] = 1
        }
      }
      window.covered = { width, height: reference.height, mask }
    }
    window.emptyNear = (around, near, far, margin) => {
      const { width, height, mask } = window.covered
      const empty = (x, y) => {
        for (let dy = -margin; dy <= margin; dy++) for (let dx = -margin; dx <= margin; dx++) {
          const px = x + dx, py = y + dy
          if (px < 0 || py < 0 || px >= width || py >= height || mask[py * width + px]) return false
        }
        return true
      }
      let best
      for (let dy = -far; dy <= far; dy++) for (let dx = -far; dx <= far; dx++) {
        const distance = Math.hypot(dx, dy)
        if (distance < near || distance > far || !empty(around[0] + dx, around[1] + dy)) continue
        if (!best || distance < best[2]) best = [around[0] + dx, around[1] + dy, distance]
      }
      return best ?? null
    }
    window.inside = (image, reference, points) => {
      let away = 0, blue = 0
      for (const [x, y] of points) {
        const i = (y * image.width + x) * 4
        away += Math.abs(image.data[i] - reference.data[i]) + Math.abs(image.data[i + 1] - reference.data[i + 1]) + Math.abs(image.data[i + 2] - reference.data[i + 2])
        blue += image.data[i + 2] - image.data[i]
      }
      return { away: away / points.length, blue: blue / points.length }
    }
  })()`)
  return page
}
const reveal = (page: Page) => until(page, `(() => {
  const canvas = ${el(canvas)}
  canvas.scrollIntoView({ block: 'center', behavior: 'instant' })
  const rect = canvas.getBoundingClientRect()
  return rect.top >= 0 && rect.bottom <= innerHeight && rect.left >= 0 && rect.right <= innerWidth
})()`, "canvas fully inside the viewport")
const quiet = async (page: Page) => { await reveal(page); await page.evaluate(`window.quiet()`) }
const take = async (page: Page, name: string) => {
  const data = await page.screenshot()
  await page.evaluate(`(async () => { window.shots[${JSON.stringify(name)}] = await window.shoot(${JSON.stringify(data)}); return true })()`)
}
const shoot = async (page: Page, name: string) => {
  const deadline = performance.now() + 20_000
  await quiet(page)
  await until(page, `!${el(canvas)}.hasAttribute('data-camera-glide') && !${el(canvas)}.hasAttribute('data-assembly-glide')`, "camera and assembly at rest")
  await take(page, name)
  while (performance.now() < deadline) {
    await take(page, `${name}:next`)
    if ((await delta(page, name, `${name}:next`)).points.length === 0 && await page.evaluate(`window.drawn(window.shots[${JSON.stringify(name)}]) > 300`, decodeBoolean)) return
    await page.evaluate(`(() => { window.shots[${JSON.stringify(name)}] = window.shots[${JSON.stringify(name + ":next")}]; return true })()`)
  }
  throw new Error(`The canvas never settled for ${name}`)
}
type Delta = { points: [number, number, number][]; box: [number, number, number, number]; area: number; scale: number }
type Inside = { away: number; blue: number }
const delta = async (page: Page, a: string, b: string): Promise<Delta> => JSON.parse(await page.evaluate(`JSON.stringify(window.delta(window.shots[${JSON.stringify(a)}], window.shots[${JSON.stringify(b)}]))`, decodeString))
const inside = async (page: Page, name: string, points: readonly (readonly number[])[]): Promise<Inside> => JSON.parse(await page.evaluate(`JSON.stringify(window.inside(window.shots[${JSON.stringify(name)}], window.shots.gear1, ${JSON.stringify(points)}))`, decodeString))
const emptyNear = async (page: Page, groups: readonly string[], around: readonly number[]): Promise<readonly number[] | null> => {
  await page.evaluate(`(() => { window.silhouette(window.shots.none, ${JSON.stringify(groups)}); return true })()`)
  return JSON.parse(await page.evaluate(`JSON.stringify(window.emptyNear(${JSON.stringify(around)}, 8, 80, 6))`, decodeString))
}
const gear = async (page: Page, value: number, speed: string) => {
  await page.evaluate(`${el(`${bike} [data-input="gear"] [data-value="${value}"]`)}.click()`)
  await until(page, `${output("speed")} === '${speed}'`, `gear ${value}`)
}
type Created = { bindings: { part: string; property: string; node: string }[]; scene: { parts: { id: string; group?: string; connects?: string[] }[] } }
const fixture = async () => {
  const lines: Created[] = (await source).split("\n").flatMap(line => line.startsWith("{") ? [JSON.parse(line)] : [])
  const create = lines.find(entry => "bindings" in entry)
  if (!create) throw new Error("The bicycle fixture has no create block")
  return { bindings: create.bindings, parts: create.scene.parts }
}

test("the bicycle's chain path comes from the data: the active gear shows only its own chain link and sprocket highlight, and the crankset connects every link", async () => {
  const { bindings, parts } = await fixture()
  const visible = bindings.filter(binding => binding.property === "visible")
  expect(visible.map(binding => binding.part)).toEqual([1, 2, 3, 4, 5, 6, 7].map(n => `chain-${n}`))
  expect(visible.map(binding => binding.node)).toEqual([1, 2, 3, 4, 5, 6, 7].map(n => `on-${n}`))
  expect(bindings.filter(binding => binding.property === "highlight").map(binding => binding.part)).toEqual([1, 2, 3, 4, 5, 6, 7].map(n => `sprocket-${n}`))
  expect(parts.find(part => part.id === "crankset")?.connects).toEqual([1, 2, 3, 4, 5, 6, 7].map(n => `chain-${n}`))
  expect(parts.filter(part => part.id.startsWith("chain-")).every(part => part.group === "drivetrain")).toBe(true)

  const page = await open()
  try {
    await shoot(page, "gear4-a")
    await shoot(page, "gear4-b")
    expect((await delta(page, "gear4-a", "gear4-b")).points.length).toBe(0)
    await gear(page, 5, "23.52 km/h")
    await shoot(page, "gear5")
    const moved = await delta(page, "gear4-a", "gear5")
    expect(moved.points.length).toBeGreaterThan(40)
    expect(moved.points.length).toBeLessThan(moved.area * 0.04)
    expect(moved.box[2] - moved.box[0]).toBeLessThan((await page.evaluate(`${el(canvas)}.getBoundingClientRect().width * ${moved.scale}`, decodeNumber)) * 0.6)

    await gear(page, 4, "20.16 km/h")
    await shoot(page, "gear4-again")
    expect((await delta(page, "gear4-a", "gear4-again")).points.length).toBe(0)
  } finally { await page.close() }
}, 90_000)

test("selecting the drivetrain by keyboard or by a pointer click on the chain path lights the same pixels, and a click in empty space beside it selects nothing", async () => {
  const page = await open()
  try {
    for (const group of ["frame", "wheels", "brakes", "cockpit"]) {
      await page.evaluate(`${el(`${bike} .scene-view__part[data-part="${group}"]`)}.click()`)
      await page.evaluate(`[...document.querySelectorAll('${bike} .scene-view__detail button')].find(button => button.textContent === 'Hide').click()`)
      await until(page, `${el(`${bike} .scene-view__detail`)}.textContent.includes('Hidden:')`, `${group} hidden`)
    }
    await page.evaluate(`${el(canvas)}.focus()`)
    await page.pressKey("Escape", "Escape", 27)
    await until(page, `${el(`${bike} .scene-view__part[aria-pressed="true"]`)} === null`, "nothing selected")
    await shoot(page, "gear4")
    await gear(page, 5, "23.52 km/h")
    await shoot(page, "gear5")
    await gear(page, 1, "13.23 km/h")
    await shoot(page, "gear1")
    const moved = await delta(page, "gear4", "gear5")
    const key4 = (point: readonly number[]) => `${point[0]},${point[1]}`
    const only4 = new Set((await delta(page, "gear4", "gear1")).points.map(key4))
    const at5 = new Set((await delta(page, "gear5", "gear1")).points.map(key4))
    const present = new Set(moved.points.map(key4).filter(point => only4.has(point) && !at5.has(point)))
    const span = moved.box[2] - moved.box[0]
    const path = moved.points.filter(point => present.has(key4(point)) && point[0] >= moved.box[0] + span * 0.3 && point[0] <= moved.box[0] + span * 0.7)
    expect(path.length).toBeGreaterThan(20)
    await gear(page, 4, "20.16 km/h")
    await shoot(page, "gear4-recheck")
    expect((await delta(page, "gear4", "gear4-recheck")).points.length).toBe(0)
    await page.evaluate(`${el(canvas)}.focus()`)
    await shoot(page, "none")
    const none = await inside(page, "none", path)
    expect(await pressed(page)).toBe("")

    const key = (value: string, code: string, vk: number) => page.pressKey(value, code, vk, value)
    await key("3", "Digit3", 51)
    await until(page, `${el(`${bike} .scene-view__part[data-part="drivetrain"]`)}.getAttribute('aria-pressed') === 'true'`, "drivetrain by keyboard")
    expect(await pressed(page)).toBe("Drivetrain")
    await shoot(page, "keyboard-drivetrain")
    const lit = await inside(page, "keyboard-drivetrain", path)
    expect(lit.blue).toBeGreaterThan(none.blue + 2)

    await page.pressKey("Escape", "Escape", 27)
    await until(page, `${el(`${bike} .scene-view__part[aria-pressed="true"]`)} === null`, "cleared")
    await shoot(page, "cleared")
    expect((await delta(page, "none", "cleared")).points.length).toBe(0)

    const neighbours = (point: readonly number[]) => [-2, -1, 0, 1, 2].flatMap(dx => [-2, -1, 0, 1, 2].filter(dy => present.has(`${point[0]! + dx},${point[1]! + dy}`))).length
    const interior = path.reduce<{ point: readonly number[]; score: number } | undefined>((best, point) => neighbours(point) > (best?.score ?? 0) ? { point, score: neighbours(point) } : best, undefined)
    expect(interior).toBeDefined()
    expect(interior!.score).toBeGreaterThanOrEqual(5)
    const empty = await emptyNear(page, ["keyboard-drivetrain"], interior!.point)
    expect(empty).not.toBeNull()
    await quiet(page)
    const origin = await page.evaluate(`(() => { const r = ${el(canvas)}.getBoundingClientRect(); return [Math.round(r.left * ${moved.scale}), Math.round(r.top * ${moved.scale})] })()`, decodeArray(decodeNumber))
    const toClient = (point: readonly number[]) => [(origin[0]! + point[0]! + 0.5) / moved.scale, (origin[1]! + point[1]! + 0.5) / moved.scale] as const
    const [x, y] = toClient(interior!.point)
    await page.mouse("mouseMoved", x, y)
    await page.mouse("mousePressed", x, y)
    await page.mouse("mouseReleased", x, y)
    expect(await pressed(page)).toBe("Drivetrain")
    await shoot(page, "pointer-drivetrain")
    expect((await delta(page, "keyboard-drivetrain", "pointer-drivetrain")).points.length).toBe(0)

    await page.pressKey("Escape", "Escape", 27)
    await until(page, `${el(`${bike} .scene-view__part[aria-pressed="true"]`)} === null`, "cleared again")
    const [nearX, nearY] = toClient(empty!)
    await page.mouse("mouseMoved", nearX, nearY)
    await page.mouse("mousePressed", nearX, nearY)
    await page.mouse("mouseReleased", nearX, nearY)
    expect(await pressed(page)).toBe("")
  } finally { await page.close() }
}, 90_000)

test("selecting a group by keyboard lists the groups it connects to and clears them for a group with none", async () => {
  const page = await open()
  try {
    await page.evaluate(`${el(canvas)}.focus()`)
    const links = () => page.evaluate(`[...document.querySelectorAll('${bike} .scene-view__links .scene-view__link')].map(link => link.textContent).join(',')`, decodeString)
    await page.pressKey("1", "Digit1", 49, "1")
    await until(page, `${el(`${bike} .scene-view__part[data-part="frame"]`)}.getAttribute('aria-pressed') === 'true'`, "frame by keyboard")
    expect(await links()).toBe("Drivetrain,Cockpit")
    await page.pressKey("4", "Digit4", 52, "4")
    await until(page, `${el(`${bike} .scene-view__part[data-part="brakes"]`)}.getAttribute('aria-pressed') === 'true'`, "brakes by keyboard")
    expect(await links()).toBe("")
  } finally { await page.close() }
}, 60_000)
