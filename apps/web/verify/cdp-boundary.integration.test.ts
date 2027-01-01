import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser } from "./cdp"

let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  const executable = process.env.YCODING_WEB_CHROME
  if (!executable) throw new Error("YCODING_WEB_CHROME is required")
  browser = await launchBrowser(executable, 640, 480)
}, 30_000)

afterAll(async () => { await browser?.close() })

test("evaluation applies the caller decoder after an asynchronous browser result", async () => {
  const page = await browser.openPage()
  try {
    const size = await page.evaluate("Promise.resolve({ size: 7 })", (value: unknown) => {
      if (typeof value !== "object" || value === null || !("size" in value) || typeof value.size !== "number") throw new Error("Expected numeric size")
      return value.size
    })
    expect(size).toBe(7)
  } finally { await page.close() }
}, 15_000)

test("evaluation rejects when the caller decoder refuses the browser value", async () => {
  const page = await browser.openPage()
  try {
    const outcome = await page.evaluate("41", (_value: unknown) => { throw new Error("The caller decoder refused this result") }).then(
      (value) => ({ status: "resolved", value }),
      (cause: unknown) => ({ status: "rejected", message: cause instanceof Error ? cause.message : String(cause) }),
    )
    expect(outcome).toEqual({ status: "rejected", message: "The caller decoder refused this result" })
  } finally { await page.close() }
}, 15_000)

test("raw evaluation preserves values and rejects browser exceptions", async () => {
  const page = await browser.openPage()
  try {
    expect(await page.evaluate("({ text: 'fixture', items: [1, false, null] })")).toEqual({ text: "fixture", items: [1, false, null] })
    expect(await page.evaluate("undefined")).toBeUndefined()
    const outcome = await page.evaluate("(() => { throw new Error('Browser evaluation failed') })()").then(
      () => "resolved",
      (cause: unknown) => cause instanceof Error ? cause.message : String(cause),
    )
    expect(outcome).toContain("Browser evaluation failed")
  } finally { await page.close() }
}, 15_000)

test("a reply Chrome never sends fails that page alone and the next page still opens", async () => {
  const short = await launchBrowser(process.env.YCODING_WEB_CHROME!, 640, 480, { replyDeadline: 1_000 })
  try {
    const hung = await short.openPage()
    await expect(hung.evaluate("new Promise(() => {})")).rejects.toThrow("Runtime.evaluate: no reply from Chrome within 1000ms")
    await hung.close()
    const next = await short.openPage()
    expect(await next.evaluate("1 + 1")).toBeDefined()
    await next.close()
  } finally { await short.close() }
}, 10_000)


test("single-origin mode allows the isolated worker and denies even a second loopback port before delivery", async () => {
  const received: string[] = []
  const worker = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => new Response("owned", { headers: { "Content-Type": "text/html" } }) })
  const neighbor = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: (request) => {
    received.push(new URL(request.url).pathname)
    return new Response("wrong origin")
  } })
  const page = await browser.openPage()
  try {
    await page.onlyLocalOrigin(worker.url.origin)
    await page.navigate(worker.url.href)
    expect(await page.evaluate("document.body.innerText")).toBe("owned")
    expect(await page.evaluate(`fetch('/same').then(r => r.text())`)).toBe("owned")
    const other = new URL("/must-not-arrive", neighbor.url)
    expect(await page.evaluate(`fetch(${JSON.stringify(other.href)}, { mode: 'no-cors' }).then(() => true, () => false)`)).toBe(false)
    expect(received).toEqual([])
    expect(page.networkFailures()).toHaveLength(1)
    for (const value of ["http://example.invalid", "http://127.0.0.1:0", worker.url.origin + "/sub", "file:///tmp/file"]) {
      expect(await page.onlyLocalOrigin(value).then(() => "accepted", (cause: unknown) => cause instanceof Error ? cause.message : "unknown")).toBe("Isolated loopback origin required")
    }
  } finally {
    await Promise.all([worker.stop(true), neighbor.stop(true), page.close()])
  }
}, 30_000)
