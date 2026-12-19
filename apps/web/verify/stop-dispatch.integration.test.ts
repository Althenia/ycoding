import { afterAll, beforeAll, expect, test } from "bun:test"
import type { ViteDevServer } from "vite"
import { Server } from "node:http"
import { launchBrowser, decodeNumber, decodeRecord, type Page } from "./cdp"

const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chrome executable.")
let server: ViteDevServer
let listener: Server
let browser: Awaited<ReturnType<typeof launchBrowser>>
let origin: string

beforeAll(async () => {
  process.env.YCODING_WEB_VERIFY = "1"
  const { createServer } = await import("vite")
  server = await createServer({ root: import.meta.dir.replace(/\/verify$/, ""), cacheDir: new URL("../../../.cache/tmp/web-stop/vite-stop", import.meta.url).pathname, server: { middlewareMode: true, hmr: false, ws: false } })
  listener = new Server(server.middlewares)
  await new Promise<void>((resolve, reject) => { listener.once("error", reject); listener.listen(0, "127.0.0.1", resolve) })
  const address = listener.address()
  if (!address || typeof address === "string") throw new Error("Missing ephemeral Vite address")
  origin = `http://127.0.0.1:${address.port}`
  browser = await launchBrowser(executable, 1440, 900)
})

const corpus = (name: string) => Bun.file(`${import.meta.dir}/../../schema/tests/fixtures/ui-v2/${name}.md`).text()
const until = async (page: Page, expression: string, label: string) => {
  for (let attempt = 0; attempt < 400; attempt++) {
    if (await page.evaluate(expression) === true) return
    await new Promise(resolve => setTimeout(resolve, 25))
  }
  throw new Error(`Timed out waiting for ${label}`)
}
const show = (page: Page, id: string, text: string, running: boolean) => page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time:{created: 9000, consumed: 9001} }, { id:'${id}', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(text)} }], time:{ created: 9100${running ? "" : ", completed: 9200"} } }], [], ${running})`)

test("Stop on a settled transcript dispatches without reading scroll geometry or selection, with and without a mounted scene", async () => {
  const page = await browser.openPage()
  await page.setViewport(1440, 900)
  await page.injectOnNewDocument(`(() => {
    const log = window.__geometry = { armed: false, reads: {} }
    const watch = (proto, name) => {
      const descriptor = Object.getOwnPropertyDescriptor(proto, name)
      Object.defineProperty(proto, name, { configurable: true, get() {
        if (log.armed) log.reads[name] = (log.reads[name] ?? 0) + 1
        return descriptor.get.call(this)
      } })
    }
    watch(Element.prototype, 'scrollHeight')
    watch(Element.prototype, 'clientHeight')
    watch(HTMLElement.prototype, 'offsetParent')
    watch(Selection.prototype, 'isCollapsed')
  })()`)
  await page.navigate(`${origin}/verify/remote.html?scenario=connected-evidence-1440&sessionView=focus&theme=dark`)
  await until(page, `!!document.querySelector('.composer-resident:not([inert]) .composer__input')`, "composer")
  const reads: Record<string, Record<string, number>> = {}
  for (const sample of ["scene", "text"] as const) {
    const text = await corpus(sample === "scene" ? "cooler" : "text-only")
    await show(page, `msg_${sample}_a`, text, false)
    await show(page, `msg_${sample}_b`, text, true)
    await until(page, `!!document.querySelector('.mini-composer__interrupt:enabled')`, "Stop control")
    await new Promise(resolve => setTimeout(resolve, 1500))
    const box = await page.evaluate(`(() => { const r = document.querySelector('.mini-composer__interrupt').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 } })()`, decodeRecord)
    const before = await page.evaluate(`window.remoteOperationReport().operations['session.interrupt'] ?? 0`, decodeNumber)
    await page.evaluate(`window.__geometry.reads = {}; window.__geometry.armed = true`)
    await page.mouse("mouseMoved", Number(box.x), Number(box.y))
    await page.mouse("mousePressed", Number(box.x), Number(box.y))
    await page.mouse("mouseReleased", Number(box.x), Number(box.y))
    await until(page, `(window.remoteOperationReport().operations['session.interrupt'] ?? 0) === ${before + 1}`, "one interrupt dispatch")
    await new Promise(resolve => setTimeout(resolve, 400))
    reads[sample] = decodeRecord(await page.evaluate(`window.__geometry.armed = false, window.__geometry.reads`)) as Record<string, number>
    expect(await page.evaluate(`window.remoteOperationReport().operations['session.interrupt'] ?? 0`, decodeNumber)).toBe(before + 1)
  }
  expect(reads.scene?.scrollHeight ?? 0).toBe(0)
  expect(reads.scene?.clientHeight ?? 0).toBe(0)
  expect(reads.scene?.isCollapsed ?? 0).toBe(0)
  expect(reads.text).toEqual({})
  await page.close()
}, 120_000)
