import { expect, test } from "bun:test"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createServer, type Plugin } from "vite"
import solidPlugin from "vite-plugin-solid"
import { remotePayloadCodecs } from "@ycoding-ai/remote"
import { writeWireMessage } from "@ycoding-ai/remote/wire"
import { decodeNumber, decodeRecord, launchBrowser, until, type Page } from "./cdp"

const root = join(import.meta.dir, "..")
const entry = "/src/__usage-feature-check.tsx"
const mount: Plugin = {
  name: "usage-feature-check",
  enforce: "pre",
  resolveId: (id) => id === entry ? root + entry : undefined,
  load: (id) => id !== root + entry ? undefined : `
    import { render } from 'solid-js/web'
    import { createSignal } from 'solid-js'
    import { remotePayloadCodecs } from '@ycoding-ai/remote'
    import { readWireMessage } from '@ycoding-ai/remote/wire'
    import { readUsageOverview } from './remote/queries'
    import { settleUsageSection } from './remote/ui/usage-model'
    import { UsageFeatures } from './remote/ui/usage-features'
    import './remote/ui/usage-filters.css'
    import './remote/ui/usage.css'
    import './remote/ui/settings-page.css'
    import './remote/ui/screen-index.css'
    import './remote/ui/management-pages.css'
    import './styles/tokens.css'
    import './styles/base.css'
    import './styles/remote.css'
    import './styles/workbench.css'
    const codec = remotePayloadCodecs.get('usage.dashboard').result
    const [state, setState] = createSignal()
    const host = document.querySelector('.usage-page')
    window.publish = encoded => {
      const bytes = Uint8Array.from(atob(encoded), c => c.charCodeAt(0))
      const value = readUsageOverview(readWireMessage(codec.schema, codec.decode(bytes)).data)
      if (!value?.data?.features) throw new Error('Expected a ready feature publication')
      setState(previous => settleUsageSection(previous, value))
      if (!host.children.length) render(() => <UsageFeatures state={state()} connected={navigator.onLine} />, host)
      return state().data.features
    }`,
  configureServer(server) {
    server.middlewares.use("/feature-check", (_request, response) => {
      response.setHeader("Content-Type", "text/html; charset=utf-8")
      response.end(`<!doctype html><html lang="en" data-scheme="default"><head><meta name="viewport" content="width=device-width,initial-scale=1"></head>
        <body><div class="app app--suite app--usage"><div class="workspace"><main class="workspace__main"><div class="workspace__scroll">
          <div class="route-panel route-panel--active"><section class="preferences suite-page suite-page--wide suite-page--bare">
            <article class="preferences__body"><div class="preferences__inner"><div class="usage-page"></div></div></article>
          </section></div></div></main></div></div><script type="module" src="${entry}"></script></body></html>`)
    })
  },
}

const settle = (page: Page) => page.evaluate(`(async () => {
  await document.fonts.ready
  await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))
  await Promise.all(document.getAnimations().map(animation => animation.finished))
})()`)

const layout = (page: Page, root: string) => page.evaluate(`(() => {
  const scope = document.querySelector('${root}')
  return [...scope.querySelectorAll('button, strong, span, time, h3, p, small, dt, dd')].flatMap(node => {
    if (!node.getClientRects().length) return []
    const style = getComputedStyle(node)
    const bounds = node.getBoundingClientRect()
    if (bounds.left < -1 || bounds.right > innerWidth + 1 || node.scrollWidth > node.clientWidth + 1) return [node.tagName + ' overflow']
    if (![...node.childNodes].some(child => child.nodeType === 3 && child.textContent.trim())) return []
    return parseFloat(style.lineHeight) < parseFloat(style.fontSize) ? [node.tagName + ' compressed'] : []
  })
})()`)

test("a real empty dashboard keeps the sort icon aligned, receipt readable and trigger focused after updates", async () => {
  const chrome = process.env.YCODING_WEB_CHROME
  if (!chrome || process.stdin.isTTY) throw new Error("Set YCODING_WEB_CHROME and pipe the empty Rust usage.dashboard publication to stdin.")
  const data = decodeRecord(await Bun.stdin.json())
  expect(decodeRecord(data.features).status).toBe("no_observations")
  const codec = remotePayloadCodecs.get("usage.dashboard")!.result
  const bytes = Buffer.from(codec.encode(writeWireMessage(codec.schema, { data }))).toString("base64")
  const publish = `window.publish(${JSON.stringify(bytes)})`
  const cacheDir = await mkdtemp(join(tmpdir(), "usage-features-"))
  const server = await createServer({ root, cacheDir, configFile: false, plugins: [mount, solidPlugin({ hot: false })], server: { host: "127.0.0.1", port: 0, hmr: false, ws: false }, logLevel: "error" })
  try {
    await server.listen()
    const browser = await launchBrowser(chrome, 1363, 900)
    try {
      const check = async (width: number, theme: string, scale: number) => {
        const page = await browser.openPage()
        try {
          await page.setViewport(width, width === 375 ? 812 : 900)
          await page.setCoarsePointer(width === 375)
          await page.setReducedMotion(scale === 2)
          await page.navigate(new URL("feature-check", server.resolvedUrls!.local[0]).href)
          await until(page, `typeof window.publish === 'function'`)
          await page.evaluate(`document.documentElement.dataset.theme = '${theme}'`)
          expect(await page.evaluate(publish)).toEqual(data.features)
          await page.evaluate(`for (const step of ['2xs', 'xs', 'sm', 'md']) {
            const name = '--yc-size-' + step, root = document.documentElement
            root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * ${scale} + 'px')
          }`)
          await settle(page)
          const overview = await layout(page, ".usage-features")
          const offset = await page.evaluate(`(() => {
            const control = document.querySelector('[aria-controls="usage-feature-options"]')
            const range = document.createRange()
            range.selectNodeContents(control.firstChild)
            const center = rect => rect.top + rect.height / 2
            return Math.abs(center(control.querySelector('svg').getBoundingClientRect()) - center(range.getBoundingClientRect()))
          })()`, decodeNumber)
          await page.evaluate(`window.trigger = document.querySelector('[data-feature-id="service.harness"] button'); trigger.focus(); trigger.scrollIntoView({ block: 'center', behavior: 'instant' })`)
          const position = `trigger.getBoundingClientRect().top - document.querySelector('.workspace__scroll').getBoundingClientRect().top`
          const top = await page.evaluate(position, decodeNumber)
          await page.pressKey("Enter", "Enter", 13, "\r")
          await until(page, `!!document.querySelector('dialog[open] .feature-receipt')`)
          await settle(page)
          const receipt = await layout(page, ".feature-receipt")
          await page.evaluate(publish)
          await settle(page)
          expect(await page.evaluate(`document.activeElement.matches('dialog[open] .overlay__close')`)).toBe(true)
          await page.pressEscape()
          await until(page, `!document.querySelector('.overlay--feature-evidence')`)
          expect(await page.evaluate(`document.activeElement === trigger`)).toBe(true)
          expect(Math.abs(await page.evaluate(position, decodeNumber) - top)).toBeLessThanOrEqual(1)
          expect(overview).toEqual([])
          expect(receipt).toEqual([])
          expect(offset).toBeLessThanOrEqual(0.5)
        } finally { await page.close() }
      }
      const results = await Promise.allSettled([375, 1363].flatMap((width) => ["light", "dark"].flatMap((theme) => [1, 2].map((scale) => check(width, theme, scale)))))
      for (const result of results) if (result.status === "rejected") throw result.reason
    } finally { await browser.close() }
  } finally {
    await server.close()
    await rm(cacheDir, { recursive: true })
  }
}, 180_000)
