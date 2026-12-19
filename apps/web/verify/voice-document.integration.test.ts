import { afterAll, beforeAll, expect, test } from "bun:test"
import { createServer, type ViteDevServer } from "vite"
import { launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
let server: ViteDevServer
let browser: Awaited<ReturnType<typeof launchBrowser>>
let origin: string

beforeAll(async () => {
  server = await createServer({ root: new URL("../", import.meta.url).pathname, server: { host: "127.0.0.1", port: 0 }, plugins: [{
    name: "voice-document-policy-fixture",
    configureServer(instance) {
      instance.middlewares.use((request, response, next) => {
        const url = new URL(request.url ?? "/", "http://localhost")
        if (url.pathname === "/api/me") {
          response.writeHead(401, { "Content-Type": "application/json" }).end('{"error":{"code":"unauthorized","message":"Synthetic fixture"}}')
          return
        }
        if (request.headers["sec-fetch-dest"] === "document") {
          response.setHeader("Permissions-Policy", `microphone=${/^\/remote(?:\/|$)/.test(url.pathname) ? "(self)" : "()"}, camera=(), geolocation=()`)
        }
        next()
      })
    },
  }] })
  await server.listen()
  origin = server.resolvedUrls!.local[0]!
  for (const page of ["/", "/remote"]) {
    const html = await fetch(new URL(page, origin), { headers: { "sec-fetch-dest": "document" } }).then((response) => response.text())
    for (const match of html.matchAll(/<script[^>]*\ssrc="([^"]+)"/g)) await server.warmupRequest(new URL(match[1]!, new URL(page, origin)).pathname)
  }
  await server.waitForRequestsIdle()
  browser = await launchBrowser(chrome, 1024, 800)
}, 30_000)

afterAll(async () => { await browser?.close(); await server?.close() })

async function waitFor(page: Page, expression: string) {
  const end = performance.now() + 8_000
  while (performance.now() < end) {
    if (await page.evaluate(expression).catch(() => false) === true) return
    await Bun.sleep(40)
  }
  throw new Error(`Did not reach ${expression}`)
}

const policy = (page: Page) => page.evaluate(`['microphone','camera','geolocation'].map(feature => document.featurePolicy.allowsFeature(feature))`)

test("crossing the Remote boundary gets a new document policy in both directions", async () => {
  const page = await browser.openPage()
  try {
    await page.navigate(new URL("/", origin).href)
    await waitFor(page, `!!document.querySelector('.app-header__cta a[href="/remote"]')`)
    expect(await policy(page)).toEqual([false, false, false])
    const publicDocument = await page.evaluate("performance.timeOrigin")
    await page.evaluate(`document.querySelector('.app-header__cta a[href="/remote"]').click()`).catch(() => undefined)
    await waitFor(page, `location.pathname === '/remote' && !!document.querySelector('a[href="/docs/usage/remote"]')`)
    expect(await policy(page)).toEqual([true, false, false])
    const remoteDocument = await page.evaluate("performance.timeOrigin")
    expect(remoteDocument).not.toBe(publicDocument)
    await page.evaluate(`document.querySelector('a[href="/docs/usage/remote"]').click()`).catch(() => undefined)
    await waitFor(page, `location.pathname === '/docs/usage/remote' && !!document.querySelector('.docs-article')`)
    expect(await policy(page)).toEqual([false, false, false])
    expect(await page.evaluate("performance.timeOrigin")).not.toBe(remoteDocument)
    await page.evaluate("history.back()")
    await waitFor(page, `location.pathname === '/remote' && !!document.querySelector('a[href="/docs/usage/remote"]')`)
    expect(await policy(page)).toEqual([true, false, false])
  } finally { await page.close() }
}, 30_000)

test("direct Remote deep links do not turn similar public paths into eligible documents", async () => {
  const page = await browser.openPage()
  try {
    for (const hop of [{ path: "/remote/session?session_id=ses_synthetic", expected: [true, false, false] }, { path: "/remote-other", expected: [false, false, false] }]) {
      await page.navigate(new URL(hop.path, origin).href)
      expect(await policy(page)).toEqual(hop.expected)
    }
  } finally { await page.close() }
}, 30_000)
