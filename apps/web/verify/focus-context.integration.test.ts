import { afterAll, beforeAll, expect, test } from "bun:test"
import { createServer } from "vite"
import { decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
let server: Awaited<ReturnType<typeof createServer>>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = await createServer({ root: `${import.meta.dir}/..`, server: { host: "127.0.0.1", port: 0, hmr: false, ws: false }, logLevel: "error" })
  await server.listen()
  browser = await launchBrowser(chrome, 1363, 936)
}, 30_000)
afterAll(async () => { await browser?.close(); await server?.close() })

const until = async (page: Page, expression: string) => {
  const deadline = performance.now() + 12_000
  while (performance.now() < deadline) {
    if (await page.evaluate(`!!(${expression})`)) return
    await Bun.sleep(30)
  }
  throw new Error(`Not ready: ${expression}`)
}
const panel = `document.querySelector('#companion-context:not([hidden])')`
const element = (selector: string) => `${panel}?.querySelector('${selector}')`
const measure = (id: string, completed: number, used: number) => ({
  type: "assistant", id, model: { id: "gpt-6", providerID: "openai" }, time: { created: completed - 1, completed },
  diagnostics: { contextUsed: used, contextLimit: 500000 }, tokens: { input: used, output: 0, reasoning: 0, cache: { read: 0, write: 0 } }, content: [{ type: "text", text: "Measured" }],
})
const event = (id: string, completed: number, inputTokens: number, retainedTokens: number) => ({
  type: "compaction", id, jobID: id, status: "completed", time: { created: completed - 1, completed },
  metrics: { inputTokens, retainedTokens, excludedMessages: 1, excludedParts: 1 },
})
const open = async (page: Page, screen: number) => {
  await page.navigate(`${server.resolvedUrls?.local[0]}verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded&childTranscript=ready#screen/${screen}`)
  await until(page, `${panel} && window.responseSnapshot`)
}

test("compaction inspection follows the recorded job across older history insertion and names its actual turn", async () => {
  const page = await browser.openPage()
  try {
    await open(page, 14)
    expect(await page.evaluate(`document.querySelector('#session-companion-panel .reader-panel__bar h2')?.textContent?.trim() ?? ''`, decodeString)).toBe("Context")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel')?.getAttribute('aria-label') ?? ''`, decodeString)).toBe("Session companion")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel [aria-label="Close Session companion"]') !== null`)).toBe(true)
    const rows = [measure("step1", 1000, 210000), event("cmp_1", 2000, 201000, 99000), measure("step2", 3000, 112000), event("cmp_2", 4000, 115000, 53000), measure("step3", 5000, 54000)]
    const show = (items: readonly unknown[]) => page.evaluate(`responseSnapshot(${JSON.stringify(items)}, [], false)`)
    await show(rows)
    const jump = element(".focus-context__compaction-jump")
    const detail = element(".focus-context__compaction-detail")
    const output = element(".focus-context__plot-output")
    await until(page, jump)
    await page.evaluate(`${jump}.click()`)
    expect(await page.evaluate(`${detail}.textContent`, decodeString)).toContain("201k → 99k")
    await page.evaluate(`${jump}.click()`)
    expect(await page.evaluate(`${detail}.textContent`, decodeString)).toContain("115k → 53k")
    expect(await page.evaluate(`${jump}.textContent`, decodeString)).toContain("turn 4")
    await show([measure("older", 500, 1200), ...rows])
    await until(page, `${output}.textContent.includes('Turn 5')`)
    expect(await page.evaluate(`${detail}.textContent`, decodeString)).toContain("115k → 53k")
    await page.evaluate(`${element(".focus-context__plot-hit[aria-pressed=true]")}.focus()`)
    await page.pressKey("ArrowRight", "ArrowRight", 39)
    expect(await page.evaluate(`${output}.textContent`, decodeString)).toContain("Turn 6")
    expect(await page.evaluate(`!!${detail}`)).toBe(false)
    await show([event("cmp_gap", 9000, 0, 0)].map(row => ({ ...row, metrics: undefined })))
    await until(page, `${detail}?.textContent.includes('Token counts unavailable')`)
    expect(await page.evaluate(`window.remoteMutationReport().length`)).toBe(0)
  } finally { await page.close() }
}, 45_000)

test("agent context never borrows parent metrics and breakdown and compaction shortcuts return to the parent", async () => {
  const page = await browser.openPage()
  try {
    await open(page, 14)
    const source = element("#focus-context-source")
    const jump = (screen: number) => page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', {detail: ${screen}}))`)
    await until(page, `${source}?.options.length > 1`)
    await jump(40)
    await until(page, `${source}.value && window.childSnapshotReads.some(row => row.sessionID === ${source}.value)`)
    expect(await page.evaluate(`!!${element(".focus-ring")}`)).toBe(false)
    expect(await page.evaluate(`${panel}.innerText`, decodeString)).not.toMatch(/Session tasks|Guardrail decisions|Session policy/i)
    await jump(15)
    expect(await page.evaluate(`document.querySelector('#session-companion-panel .reader-panel__bar h2')?.textContent?.trim() ?? ''`, decodeString)).toBe("Context")
    expect(await page.evaluate(`${source}.value`, decodeString)).toBe("")
    await until(page, element(".focus-context__breakdown-row[aria-expanded=true]"))
    expect(await page.evaluate(`${panel}.innerText`, decodeString)).toMatch(/Session tasks/i)
    await jump(40)
    await jump(41)
    expect(await page.evaluate(`${source}.value`, decodeString)).toBe("")
    expect(await page.evaluate(`window.remoteMutationReport().length`)).toBe(0)
  } finally { await page.close() }
}, 45_000)
