import { afterAll, beforeAll, expect, test } from "bun:test"
import { createServer } from "vite"
import { startRelayDouble } from "../test/relay-double"
import { decodeString, launchBrowser, type Page } from "./cdp"
import { idle, named, point, tap } from "./phone-connected-actions"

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

for (const result of ["ready", "unavailable"] as const) {
  test(`#14 cold Session usage stays busy until the matching report is ${result}`, async () => {
    const issued: string[] = []
    const queued = "This Usage report is queued for preparation"
    const held = Promise.withResolvers<void>()
    const rereading = Promise.withResolvers<void>()
    const relay = await startRelayDouble({ mode: "tracks", advertisedSessions: ["ses_a"], handler: async request => {
      if (request.operation === "telemetry.consent.get") return { ok: true, value: { data: { noticeVersion: 1 } } }
      if (request.operation === "session.interaction.status") return { ok: true, value: { data: { state: "unavailable" } } }
      if (request.operation !== "session.usageReport") return "default"
      issued.push(request.id)
      if (issued.length === 2) {
        rereading.resolve()
        await held.promise
      }
      if (issued.length === 2 && result === "ready") return "default"
      return { wire: (peer, dispatch) => peer.error(dispatch, "ycoding.v5.InvalidRequestError", {
        _tag: "InvalidRequestError", kind: "unavailable", message: issued.length === 1 ? queued : "Usage store is unavailable",
      }) }
    } })
    const page = await browser.openPage()
    const usage = element('[aria-labelledby="focus-context-usage"]')
    const state = "window.activityStore.state()"
    try {
      await page.setViewport(result === "ready" ? 1363 : 950, result === "ready" ? 936 : 816)
      await page.setReducedMotion(result !== "ready")
      await page.injectOnNewDocument(`localStorage.removeItem("ycoding.remote.machine")`)
      await page.navigate(`${server.resolvedUrls?.local[0]}verify/activity-order-fixture.html?relay=${encodeURIComponent(relay.wsURL("dev_1"))}`)
      await until(page, "window.activityStore?.state().sessions.some(session => session.id === 'ses_a')")
      await page.evaluate("window.activityOpen('ses_a')")
      await until(page, `${state}.live?.verified && ${state}.sessionUsage?.failure`)
      await page.evaluate("window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 14 }))")
      await until(page, usage)
      const generation = await page.evaluate(`${state}.generation`)
      expect(await page.evaluate(`${state}.sessionUsage.failure`)).toEqual({ code: "service_unavailable", message: queued })
      expect(await page.evaluate(`${usage}.ariaBusy`)).toBe("true")
      expect(await page.evaluate(`${usage}.querySelector('[role=status]').textContent`)).toBe("Reading Session usage…")
      expect(await page.evaluate(`!!${usage}.querySelector('[role=alert], dd')`)).toBe(false)
      await page.evaluate(`${usage}.querySelector('a').focus()`)
      await idle(page)
      const anchor = `${usage}.querySelector('a')`
      const position = `(() => {const port = ${usage}.closest('.reader-panel__body'); return ${anchor}.getBoundingClientRect().top - port.getBoundingClientRect().top})()`
      const top = await page.evaluate(position)
      await rereading.promise
      expect(new Set(issued).size).toBe(2)
      expect(await page.evaluate(`${usage}.ariaBusy`)).toBe("true")
      expect(await page.evaluate(`${state}.sessionUsage.failure`)).toEqual({ code: "service_unavailable", message: queued })
      held.resolve()
      await until(page, `${usage}.ariaBusy !== 'true' && ${usage}.querySelector('${result === "ready" ? "dl" : "[role=alert]"}')`)
      await idle(page)
      expect(await page.evaluate(`document.activeElement === ${anchor}`)).toBe(true)
      expect(await page.evaluate(position)).toBe(top)
      expect(await page.evaluate(`[${state}.activeDeviceID, ${state}.activeSessionID, ${state}.generation]`)).toEqual(["dev_1", "ses_a", generation])
      if (result === "ready") {
        expect(await page.evaluate(`${state}.sessionUsage`)).toEqual({ sessionID: "ses_a", total: { logical: 0, tokens: 0 } })
        expect(await page.evaluate(`${usage}.innerText`, decodeString)).not.toMatch(/Reading Session usage|read failed|\$0\.00/)
      }
      if (result === "unavailable") {
        expect(await page.evaluate(`${usage}.querySelector('[role=alert]').dataset.failureCode`)).toBe("service_unavailable")
        expect(await page.evaluate(`${usage}.querySelector('[role=alert]').textContent`)).toBe("The latest Session usage read failed: Usage store is unavailable. Refresh context to try again.")
        expect(await page.evaluate(`!!${named("Refresh context", "#companion-context")}`)).toBe(true)
      }
      const scope = { sessionID: "ses_a", input: { group: "model", scope: "session", limit: 1, additions: true } }
      expect(relay.requests.filter(r => r.operation === "session.usageReport").map(r => ({ sessionID: r.sessionID, input: r.input }))).toEqual([scope, scope])
      expect(relay.requests.filter(r => /^(usage\.|providerUsage\.|session\.prompt|telemetry\.append|telemetry\.consent\.set)/.test(r.operation) || r.input?.refresh)).toEqual([])
      expect(relay.connections).toBe(1)
      expect(relay.rejectedFrames).toEqual([])
    } finally { held.resolve(); await page.close(); await relay.stop() }
  }, 45_000)
}

test("#14 Goal tooltip clears the wrapped execution control and Escape preserves focus at 2× text", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1200, 816)
    await page.setCoarsePointer(false)
    await open(page, 14)
    const header = `document.querySelector('#session-companion-panel .companion__header')`
    const goal = `${header}.querySelector('button')`
    const tip = `document.querySelector('[role=tooltip]')`
    await until(page, `${header}?.querySelector('[data-execution=sandboxed]')`)
    await page.evaluate(`(() => {
      const root = document.documentElement
      for (const name of ['--yc-size-2xs', '--yc-size-xs', '--yc-size-sm', '--yc-size-md']) {
        root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * 2 + 'px')
      }
    })()`)
    await idle(page)
    await page.evaluate(`${goal}.nextElementSibling.focus()`)
    await page.pressKey("Tab", "Tab", 9, undefined, 8)
    await until(page, `document.activeElement === ${goal} && ${tip}?.textContent === ${goal}.ariaLabel`)
    await idle(page)
    expect(await page.evaluate(`(() => {
      const goal = ${goal}, execution = ${header}.querySelector('[data-execution=sandboxed]'), tip = ${tip}
      const word = execution.getBoundingClientRect(), bubble = tip.getBoundingClientRect()
      return {
        wrapped: word.top >= goal.getBoundingClientRect().bottom,
        described: goal.ariaDescribedByElements.includes(tip) && goal.matches(':focus-visible'),
        clear: bubble.top >= word.bottom && bubble.bottom <= innerHeight && bubble.height > 0,
        hit: execution.contains(document.elementFromPoint(word.x + word.width / 2, word.y + word.height / 2)),
      }
    })()`)).toEqual({ wrapped: true, described: true, clear: true, hit: true })
    await page.pressEscape()
    expect(await page.evaluate(`!${tip} && document.activeElement === ${goal} && !${goal}.hasAttribute('aria-describedby')`)).toBe(true)
    await page.pressKey("Tab", "Tab", 9)
    await page.pressKey("Tab", "Tab", 9)
    expect(await page.evaluate(`document.activeElement === ${header}.querySelector('[data-execution=sandboxed]')`)).toBe(true)
    expect(await page.evaluate("window.remoteMutationReport()")).toEqual([])
  } finally { await page.close() }
}, 45_000)

for (const pointer of ["fine", "coarse"] as const) {
  test(`#14 returning from Session usage keeps ${pointer} category targets clear of the sticky header`, async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(950, 816)
      await page.setCoarsePointer(pointer === "coarse")
      await page.setReducedMotion(true)
      await open(page, 14)
      const usage = element("#focus-context-usage")
      const row = (id: string) => element(`[aria-controls="focus-context-group-${id}"]`)
      await until(page, `${usage} && ${row("conversation")}`)
      await idle(page)
      for (const id of ["conversation", "tools", "files", "memory", "instructions"]) {
        const button = row(id)
        await page.evaluate(`${usage}.scrollIntoView({block:'center', behavior:'instant'})`)
        const box = await point(page, button)
        expect(box.height).toBeGreaterThanOrEqual(pointer === "coarse" ? 44 : 31)
        expect(await page.evaluate(`${button}.getBoundingClientRect().top >= document.querySelector('#session-companion-panel .companion__header').getBoundingClientRect().bottom + 4`)).toBe(true)
        if (pointer === "coarse") await tap(page, button)
        if (pointer === "fine") {
          await page.mouse("mousePressed", box.x, box.y)
          await page.mouse("mouseReleased", box.x, box.y)
        }
        await until(page, `${button}.ariaExpanded === 'true' && ${element(`#focus-context-group-${id}`)}`)
        await page.pressKey("Enter", "Enter", 13, "\r")
        await until(page, `${button}.ariaExpanded === 'false' && document.activeElement === ${button}`)
      }
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      expect(await page.evaluate(`document.activeElement === ${row("memory")}`)).toBe(true)
      await page.pressKey("Tab", "Tab", 9)
      expect(await page.evaluate(`document.activeElement === ${row("instructions")}`)).toBe(true)
      expect(await page.evaluate("window.remoteMutationReport()")).toEqual([])
    } finally { await page.close() }
  }, 45_000)
}

for (const [pointer, width, height, minimum] of [["fine", 1363, 936, 36], ["coarse", 950, 816, 44]] as const) {
  test(`#14 Context disclosures and Back to session keep ${pointer} targets and reverse Tab order`, async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, height)
      await page.setCoarsePointer(pointer === "coarse")
      await open(page, 14)
      const source = element("#focus-context-source")
      await until(page, `${source}?.options.length > 1`)
      await idle(page)
      expect(await page.evaluate(`matchMedia('(pointer: ${pointer})').matches`)).toBe(true)
      const disclosure = (label: string) => named(label, "#companion-context:not([hidden])")
      const labels = ["Diagnostics", "Compaction history", "Guardrail decisions", "Retained transcript messages", "Session policy"]
      for (const label of labels) {
        const box = await point(page, disclosure(label))
        expect(Math.min(box.width, box.height), label).toBeGreaterThanOrEqual(minimum)
      }
      const policy = disclosure("Session policy")
      await page.evaluate(`(${policy}).focus()`)
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      expect(await page.evaluate(`document.activeElement === ${disclosure("Retained transcript messages")}`)).toBe(true)
      await page.pressKey("Tab", "Tab", 9)
      expect(await page.evaluate(`document.activeElement === ${policy}`)).toBe(true)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `(${policy}).ariaExpanded === 'true' && ${panel}.innerText.includes('Permissions')`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `(${policy}).ariaExpanded === 'false'`)
      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', {detail: 40}))`)
      const back = element(".focus-context__turn-back")
      await until(page, `${source}.value && ${back} && window.childSnapshotReads.some(row => row.sessionID === ${source}.value)`)
      await idle(page)
      const center = await point(page, back)
      expect(Math.min(center.width, center.height), "Back to session").toBeGreaterThanOrEqual(minimum)
      if (pointer === "coarse") await tap(page, back)
      if (pointer === "fine") {
        await page.mouse("mousePressed", center.x, center.y)
        await page.mouse("mouseReleased", center.x, center.y)
      }
      await until(page, `${source}.value === '' && !${back} && ${policy}`)
      expect(await page.evaluate("window.remoteMutationReport()")).toEqual([])
    } finally { await page.close() }
  }, 45_000)
}
