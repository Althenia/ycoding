import { afterAll, beforeAll, expect, test } from "bun:test"
import { appendFileSync } from "node:fs"
import { launchBrowser, decodeArray, decodeNumber, decodeRecord, decodeString, type Page } from "./cdp"

const port = 4801
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
const recordPath = process.env.USAGE_STAGED_RECORD
const captures = process.env.USAGE_STAGED_CAPTURES
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 100; index++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/usage-staged-fixture.html`).then((response) => response.ok, () => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(browserPath, 1440, 1000)
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const sections = ["quotas", "spend", "daily", "monthly", "consumption", "breakdown"] as const
type Section = (typeof sections)[number]
const url = (query = "") => `http://127.0.0.1:${port}/verify/usage-staged-fixture.html?refresh-cycle${query}`
const evaluateJSON = async (page: Page, expression: string): Promise<unknown> => JSON.parse(await page.evaluate(`JSON.stringify(${expression})`, decodeString))
const field = (value: unknown, ...path: readonly string[]): unknown => path.reduce<unknown>((current, key) => (typeof current === "object" && current !== null ? Reflect.get(current, key) : undefined), value)
const snapshot = (page: Page) => evaluateJSON(page, "stageSnapshot()")
const requests = async (page: Page) => decodeArray(decodeRecord)(await evaluateJSON(page, "stageRequests()"))
const count = async (page: Page) => (await requests(page)).length
const content = (state: unknown, section: Section) => Number(field(state, "sections", section, "content"))
const placeholders = (state: unknown, section: Section) => Number(field(state, "sections", section, "placeholders"))
const until = async (page: Page, expression: string, limit = 8_000) => {
  const started = performance.now()
  while (performance.now() - started < limit) {
    if (await page.evaluate(`typeof window.stageSnapshot === 'function' && Boolean(${expression})`) === true) return performance.now() - started
    await Bun.sleep(20)
  }
  if (!await page.evaluate("typeof window.stageSnapshot === 'function'")) throw new Error("Usage fixture did not mount")
  const state = await snapshot(page)
  throw new Error(`Timed out: ${expression}; ${JSON.stringify({ requests: await requests(page), sections: summary(state), provider: field(state, "values", "providerName"), refresh: field(state, "refresh") })}`)
}
const allContent = `(() => { const s = stageSnapshot().sections; return ${JSON.stringify(sections)}.every((name) => s[name].content > 0) })()`
const clickRefresh = (page: Page, times = 1) => page.evaluate(`(() => { const button = document.querySelector('.usage-refresh'); for (let i = 0; i < ${times}; i++) button.click() })()`)
const record = (scenario: string, value: Record<string, unknown>) => {
  if (recordPath !== undefined) appendFileSync(recordPath, `${JSON.stringify({ scenario, ...value })}\n`)
}
const capture = async (page: Page, name: string) => {
  if (captures !== undefined) await Bun.write(`${captures}/${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}
const summary = (state: unknown) => Object.fromEntries(sections.map((section) => [section, `${content(state, section)}c/${placeholders(state, section)}p${Array.isArray(field(state, "sections", section, "alerts")) && Array.from(field(state, "sections", section, "alerts") as unknown[]).length > 0 ? "/alert" : ""}${Number(field(state, "sections", section, "retry")) > 0 ? "/retry" : ""}`]))
const settled = async (page: Page) => {
  await until(page, allContent)
  await until(page, "stageSnapshot().refresh?.busy === false")
}
const enterManually = async (page: Page, query = "") => {
  await page.navigate(url(`&manual-enter${query}`))
  await until(page, "typeof window.stageEnter === 'function'")
}
const open = async (page: Page, query = "") => {
  await page.navigate(url(query))
  await settled(page)
}
const leaveAndEnter = async (page: Page, plan?: string) => {
  await page.evaluate("stageLeave()")
  if (plan !== undefined) await page.evaluate(`stageNext(${plan})`)
  await page.evaluate("stageWatch()")
  const enteredAt = await page.evaluate("stageNow()", decodeNumber)
  await page.evaluate("stageEnter()")
  return enteredAt
}
const blanked = async (page: Page, from: number) => {
  const timeline = decodeArray(decodeRecord)(await evaluateJSON(page, "stageTimeline()")).filter((entry) => Number(entry["t"]) >= from)
  return sections.filter((section) => timeline.some((entry) => content(entry["state"], section) === 0))
}
const firstContent = async (page: Page, enteredAt: number) => {
  const timeline = decodeArray(decodeRecord)(await evaluateJSON(page, "stageTimeline()"))
  return Object.fromEntries(sections.map((section) => {
    const hit = timeline.find((entry) => content(entry["state"], section) > 0 && Number(entry["t"]) >= enteredAt)
    return [section, hit === undefined ? null : Math.round(Number(hit["t"]) - enteredAt)]
  }))
}

test("a cold entry shows only per-section placeholders and starts exactly one fetch", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page, "&hold-first")
    await page.evaluate("stageWatch()")
    const enteredAt = await page.evaluate("stageNow()", decodeNumber)
    await page.evaluate("stageEnter()")
    await until(page, "stageHeld() === 1 && stageSnapshot().pagePlaceholders > 0")
    const held = await snapshot(page)
    if (captures !== undefined) await until(page, "getComputedStyle(document.querySelector('.usage-spend .loading-placeholder')).visibility === 'visible'")
    await capture(page, "fixture-cold-held")
    const fetches = await count(page)
    record("cold entry (held)", { fetches, visible: summary(held), screenLoaders: field(held, "screenLoaders") })
    expect(field(held, "screenLoaders")).toBe(0)
    for (const section of sections) {
      expect(content(held, section)).toBe(0)
      expect(placeholders(held, section)).toBeGreaterThan(0)
    }
    expect(fetches).toBe(1)
    await page.evaluate("stageRelease()")
    const blocking = await until(page, allContent)
    const done = await snapshot(page)
    record("cold entry (settled)", { fetches: await count(page), visible: summary(done), blockingMs: Math.round(blocking), firstContentMs: await firstContent(page, enteredAt) })
    expect(await count(page)).toBe(1)
    expect(field(done, "pagePlaceholders")).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("an unknown entry recovers without any further event and a second unknown leaves actionable data", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ unknown: true }); stageEnter()")
    await settled(page)
    expect(field(await snapshot(page), "refresh", "disabled")).toBe(false)
    await page.evaluate("stageNext({ unknown: true }); stageNext({ unknown: true })")
    await clickRefresh(page)
    await until(page, "stageSnapshot().sections.quotas.retry === 1 && !stageSnapshot().refresh.disabled")
    const failed = await snapshot(page)
    for (const section of sections) expect(content(failed, section)).toBeGreaterThan(0)
    expect((await requests(page)).map((entry) => entry.refresh)).toEqual([false, false, true, false])
    await clickRefresh(page)
    await settled(page)
    expect(await count(page)).toBe(5)
  } finally { await page.close() }
}, 30_000)

test("a Usage notice that releases an unknown outcome is consumed by its recovery lookup", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ unknown: true }); stageNext({ hold: true }); stageEnter()")
    await until(page, "stageRequests()[0]?.settledAt")
    await page.evaluate("stageUsagePublished()")
    await until(page, "stageHeld() === 1")
    await page.evaluate("stageRelease()")
    await settled(page)
    expect((await requests(page)).map((entry) => entry.refresh)).toEqual([false, false])
  } finally { await page.close() }
}, 30_000)

test("a Usage notice during loading settles only missing reports and quota without refreshing", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ hold: true, backfilling: true, omitMonthly: true, quota: 'preparing' }); stageEnter()")
    await until(page, "stageHeld() === 1")
    await page.evaluate("stageNext({ hold: true }); stageUsagePublished(); stageUsagePublished(); stageRelease()")
    await until(page, "stageRequests().length === 2 && stageHeld() === 1 && stageSnapshot().sections.spend.content > 0")
    const partial = await snapshot(page)
    expect(field(partial, "refresh", "disabled")).toBe(true)
    expect(content(partial, "monthly")).toBe(0)
    expect(content(partial, "quotas")).toBe(0)
    expect(await page.evaluate("document.querySelector('.usage-head').textContent.includes('Totals are partial')")).toBe(true)
    await page.evaluate("stageRelease()")
    await settled(page)
    const log = await requests(page)
    expect(log.map((entry) => entry.refresh)).toEqual([false, false])
    expect(log[1]?.slots).toEqual(["monthly"])
    expect(field(await snapshot(page), "refresh", "disabled")).toBe(false)
  } finally { await page.close() }
}, 30_000)

test("a warm entry renders staged data at once and starts exactly one background fetch", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const before = await snapshot(page)
    const enteredAt = await leaveAndEnter(page, "{ hold: true }")
    const entry = await snapshot(page)
    await until(page, "stageHeld() === 1")
    const held = await snapshot(page)
    await capture(page, "fixture-warm-held")
    record("warm entry (at entry)", { fetches: await count(page), visible: summary(entry), screenLoaders: field(entry, "screenLoaders"), refresh: field(entry, "refresh") })
    record("warm entry (held)", { visible: summary(held), firstContentMs: await firstContent(page, enteredAt), sectionsEverBlank: await blanked(page, enteredAt) })
    for (const section of sections) {
      expect(content(entry, section)).toBeGreaterThan(0)
      expect(placeholders(entry, section)).toBe(0)
    }
    expect(field(entry, "screenLoaders")).toBe(0)
    expect(await blanked(page, enteredAt)).toEqual([])
    expect(await count(page)).toBe(2)
    expect(field(held, "refresh", "busy")).toBe(true)
    await page.evaluate("stageRelease()")
    await until(page, `stageSnapshot().values.tile !== ${JSON.stringify(field(before, "values", "tile"))}`)
    await settled(page)
    expect(await count(page)).toBe(2)
    expect(field(await snapshot(page), "values", "provider")).not.toBe(field(before, "values", "provider"))
  } finally { await page.close() }
}, 30_000)

test("Refresh keeps visible data, shows busy, and swaps in new results when they arrive", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const before = await snapshot(page)
    await page.evaluate("stageNext({ hold: true })")
    await page.evaluate("stageWatch()")
    const clickedAt = await page.evaluate("stageNow()", decodeNumber)
    await clickRefresh(page)
    await until(page, "stageHeld() === 1")
    const held = await snapshot(page)
    const log = await requests(page)
    await capture(page, "fixture-refresh-held")
    record("manual refresh (held)", { fetches: log.length, last: log.at(-1), visible: summary(held), refresh: field(held, "refresh"), screenLoaders: field(held, "screenLoaders") })
    expect(log).toHaveLength(2)
    expect(log[1]!["refresh"]).toBe(true)
    for (const section of sections) {
      expect(content(held, section)).toBeGreaterThan(0)
      expect(placeholders(held, section)).toBe(0)
    }
    expect(field(held, "refresh")).toEqual({ disabled: true, busy: true })
    await page.evaluate("stageRelease()")
    const waited = await until(page, `stageSnapshot().values.tile !== ${JSON.stringify(field(before, "values", "tile"))}`)
    record("manual refresh (settled)", { fetches: await count(page), swappedAfterMs: Math.round(waited), sectionsEverBlank: await blanked(page, clickedAt) })
    expect(field(await snapshot(page), "refresh", "busy")).toBe(false)
    expect(await blanked(page, clickedAt)).toEqual([])
    expect(await count(page)).toBe(2)
  } finally { await page.close() }
}, 30_000)

test("a slow provider settles only after publication invalidates the dashboard", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ prepareQuota: true }); stageWatch()")
    const enteredAt = await page.evaluate("stageNow()", decodeNumber)
    await page.evaluate("stageEnter()")
    const accounting = `(() => { const s = stageSnapshot().sections; return ['spend', 'daily', 'monthly', 'breakdown'].every((name) => s[name].content > 0) })()`
    const blocking = await until(page, accounting)
    const state = await snapshot(page)
    record("slow provider (cold)", { fetches: await count(page), visible: summary(state), accountingAfterMs: Math.round(blocking), firstContentMs: await firstContent(page, enteredAt) })
    expect(content(state, "quotas")).toBe(0)
    expect(placeholders(state, "quotas")).toBeGreaterThan(0)
    expect(content(state, "consumption")).toBe(0)
    expect(placeholders(state, "consumption")).toBeGreaterThan(0)
    expect(await count(page)).toBe(1)
    expect(Number(field(state, "screenLoaders"))).toBe(0)
    await page.evaluate("stageWatch(); stageNext({ hold: true })")
    const publicationAt = await page.evaluate("stageNow()", decodeNumber)
    await page.evaluate("stagePublishQuota('ready'); stageInventoryInvalidated()")
    await until(page, "stageHeld() === 1")
    const during = await snapshot(page)
    await page.evaluate("stageInventoryInvalidated(); stageRelease()")
    await until(page, allContent)
    await until(page, "stageRequests().length === 3 && stageSnapshot().refresh?.busy === false")
    await page.evaluate("stageInventoryInvalidated()")
    await until(page, "stageRequests().length === 4 && stageSnapshot().refresh?.busy === false")
    const after = await snapshot(page)
    const log = await requests(page)
    const gaps = await blanked(page, publicationAt)
    record("slow provider publication", { publication: await evaluateJSON(page, "stageQuotaPublication()"), inputs: log.map((item) => item.input), demand: await evaluateJSON(page, "stageQuotaDemand()"), during: summary(during), after: summary(after), gaps })
    expect(log).toHaveLength(4)
    expect(log[1]?.input).toEqual({ refresh: false })
    expect(log.slice(2).map((entry) => entry.input)).toEqual([0, 1].map(() => ({ ...decodeRecord(log[0]?.input), refresh: false })))
    expect(gaps.filter((name) => name !== "quotas" && name !== "consumption")).toEqual([])
    expect(content(after, "quotas")).toBeGreaterThan(0)
    expect(content(after, "consumption")).toBeGreaterThan(0)
    expect(field(after, "pagePlaceholders")).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("a failed quota publication settles inline without blanking staged data", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const staged = await snapshot(page)
    await leaveAndEnter(page, "{ prepareQuota: true }")
    await until(page, "stageRequests().length === 2 && stageSnapshot().refresh?.busy === false")
    await page.evaluate("stageWatch()")
    const publicationAt = await page.evaluate("stageNow()", decodeNumber)
    await page.evaluate("stagePublishQuota('error')")
    await until(page, "stageSnapshot().sections.quotas.retry === 1")
    const after = await snapshot(page)
    const log = await requests(page)
    const gaps = await blanked(page, publicationAt)
    record("failed quota publication", { publication: await evaluateJSON(page, "stageQuotaPublication()"), inputs: log.map((item) => item.input), demand: await evaluateJSON(page, "stageQuotaDemand()"), before: summary(staged), after: summary(after), gaps })
    expect(log).toHaveLength(3)
    expect(log[2]?.input).toEqual({ refresh: false })
    expect(gaps).toEqual([])
    for (const section of sections) expect(content(after, section)).toBe(content(staged, section))
    expect(field(after, "sections", "quotas", "retry")).toBe(1)
    expect(field(after, "sections", "consumption", "retry")).toBe(1)
  } finally { await page.close() }
}, 30_000)

test("unrelated invalidation reads Preparing, then quota publication settles", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const staged = await snapshot(page)
    await leaveAndEnter(page, "{ prepareQuota: true }")
    await until(page, "stageRequests().length === 2 && stageSnapshot().refresh?.busy === false")
    const from = await page.evaluate("stageNow()", decodeNumber)
    await page.evaluate("stageInventoryInvalidated()")
    await until(page, "stageRequests()[2]?.settledAt && stageSnapshot().refresh?.busy === false")
    const beforePublication = (await requests(page)).slice(2).map((entry) => entry.input)
    const preparing = await snapshot(page)
    expect(await evaluateJSON(page, "stageQuotaPublication()")).toBe("preparing")
    await page.evaluate("stageTick(); stageTick(); stageTick()")
    expect((await requests(page)).map((entry) => field(entry, "input", "refresh"))).not.toContain(true)
    await page.evaluate("stagePublishQuota('ready'); stageInventoryInvalidated()")
    await until(page, "stageRequests()[3]?.settledAt && stageSnapshot().refresh?.busy === false")
    const inputs = (await requests(page)).slice(2).map((entry) => entry.input)
    const after = await snapshot(page)
    const gaps = await blanked(page, from)
    record("inventory before quota publication", { beforePublication, inputs, staged: summary(staged), after: summary(after), gaps })
    expect(beforePublication).toEqual([{ refresh: false }])
    expect(field(preparing, "values", "provider")).toBe(field(staged, "values", "provider"))
    expect(inputs).toEqual([{ refresh: false }, { refresh: false }])
    expect(gaps).toEqual([])
    expect(field(after, "values", "provider")).toBe(field(staged, "values", "provider"))
  } finally { await page.close() }
}, 30_000)

test("overlapping invalidations coalesce into one trailing read if quota still needs settlement", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ prepareQuota: true }); stageEnter()")
    await until(page, "stageRequests()[0]?.settledAt && stageSnapshot().refresh?.busy === false")
    await page.evaluate("stageNext({ hold: true, quota: 'preparing' }); stageInventoryInvalidated()")
    await until(page, "stageHeld() === 1")
    await page.evaluate("stagePublishQuota('ready'); stageInventoryInvalidated(); stageInventoryInvalidated()")
    const whileHeld = await count(page)
    await page.evaluate("stageRelease()")
    await until(page, allContent)
    const inputs = (await requests(page)).slice(1).map((entry) => entry.input)
    record("overlapping quota invalidations", { whileHeld, inputs, after: summary(await snapshot(page)) })
    expect(whileHeld).toBe(2)
    expect(inputs).toEqual([{ refresh: false }, { refresh: false }])
    const done = await snapshot(page)
    expect(content(done, "quotas")).toBeGreaterThan(0)
    expect(content(done, "consumption")).toBeGreaterThan(0)
  } finally { await page.close() }
}, 30_000)

test("quota publication arriving before the entry answer can still settle once", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ prepareQuota: true, hold: true }); stageEnter()")
    await until(page, "stageHeld() === 1")
    await page.evaluate("stagePublishQuota('ready'); stageInventoryInvalidated()")
    const requestsWhileHeld = await count(page)
    await page.evaluate("stageRelease()")
    await until(page, allContent)
    const inputs = (await requests(page)).slice(1).map((entry) => entry.input)
    const after = await snapshot(page)
    record("quota publication before entry reply", { requestsWhileHeld, inputs, after: summary(after) })
    expect(requestsWhileHeld).toBe(1)
    expect(inputs).toEqual([{ refresh: false }])
    expect(content(after, "quotas")).toBeGreaterThan(0)
    expect(content(after, "consumption")).toBeGreaterThan(0)
  } finally { await page.close() }
}, 30_000)

test("a quota answer that is still preparing leaves the staged providers in place", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const before = await snapshot(page)
    await leaveAndEnter(page, "{ quota: 'preparing' }")
    await until(page, "stageRequests().length === 2 && stageSnapshot().refresh?.busy === false")
    const state = await snapshot(page)
    record("slow provider (warm, preparing answer)", { fetches: await count(page), visible: summary(state) })
    expect(content(state, "quotas")).toBe(content(before, "quotas"))
    expect(content(state, "consumption")).toBe(content(before, "consumption"))
    for (const section of sections) expect(content(state, section)).toBeGreaterThan(0)
    expect(await count(page)).toBe(2)
  } finally { await page.close() }
}, 30_000)

test("a failed provider answer leaves the other sections and its own staged data intact, with Retry", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const before = await snapshot(page)
    await leaveAndEnter(page, "{ quota: 'error' }")
    await until(page, "stageRequests().length === 2 && stageSnapshot().refresh?.busy === false")
    const state = await snapshot(page)
    record("failed provider (warm)", { fetches: await count(page), visible: summary(state), alerts: field(state, "sections", "quotas", "alerts") })
    for (const section of sections) expect(content(state, section)).toBeGreaterThan(0)
    expect(content(state, "quotas")).toBe(content(before, "quotas"))
    expect(Number(field(state, "sections", "quotas", "retry"))).toBe(1)
    expect(String(field(state, "sections", "quotas", "alerts"))).toContain("Provider quotas are unavailable")
    await page.evaluate("stageNext({})")
    await page.evaluate(`[...document.querySelectorAll('.usage-quotas button')].find((button) => button.textContent.trim() === 'Retry').click()`)
    await until(page, "stageRequests().length === 3")
    await until(page, "document.querySelectorAll('.usage-quotas [role=alert]').length === 0")
    const retried = (await requests(page))[2]!
    record("failed provider (retry)", { last: retried })
    expect(retried["input"]).toEqual({ refresh: true })
    expect(retried["slots"]).toEqual([])
    expect(content(await snapshot(page), "quotas")).toBeGreaterThan(0)
  } finally { await page.close() }
}, 30_000)

test("a failed provider on a cold entry fails inline in its own section and the rest load", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ quota: 'error' })")
    await page.evaluate("stageEnter()")
    await until(page, `(() => { const s = stageSnapshot().sections; return ['spend', 'daily', 'monthly', 'breakdown'].every((name) => s[name].content > 0) })()`)
    const state = await snapshot(page)
    record("failed provider (cold)", { fetches: await count(page), visible: summary(state) })
    expect(Number(field(state, "sections", "quotas", "retry"))).toBe(1)
    expect(Number(field(state, "sections", "consumption", "retry"))).toBe(1)
    expect(placeholders(state, "quotas")).toBe(0)
    expect(await count(page)).toBe(1)
  } finally { await page.close() }
}, 30_000)

test("a failed whole read keeps staged data and names each failed section with Retry", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const before = await snapshot(page)
    await leaveAndEnter(page, "{ fail: true }")
    await until(page, "stageRequests().length === 2 && stageSnapshot().refresh?.busy === false", 1_500)
    const state = await snapshot(page)
    record("failed read (warm)", { fetches: await count(page), visible: summary(state), screenLoaders: field(state, "screenLoaders") })
    expect(field(state, "screenLoaders")).toBe(0)
    expect(field(state, "pagePlaceholders")).toBe(0)
    for (const section of sections) {
      expect(content(state, section)).toBe(content(before, section))
      expect(String(field(state, "sections", section, "alerts"))).toContain("Synthetic usage failure")
      expect(field(state, "sections", section, "retry")).toBe(1)
    }
    await page.evaluate(`[...document.querySelectorAll('.usage-quotas button')].find((button) => button.textContent.trim() === 'Retry').click()`)
    await until(page, "stageRequests().length === 3 && stageSnapshot().sections.quotas.alerts.length === 0")
    expect((await requests(page))[2]?.["input"]).toEqual({ refresh: true })
    expect(field(await snapshot(page), "sections", "breakdown", "retry")).toBe(1)
  } finally { await page.close() }
}, 30_000)

test("a double Refresh and a re-entry mid-flight start no second fetch", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    await page.evaluate("stageNext({ hold: true })")
    await clickRefresh(page, 2)
    await until(page, "stageHeld() === 1")
    record("double refresh", { fetches: await count(page) })
    expect(await count(page)).toBe(2)
    await page.evaluate("stageRelease()")
    await until(page, "stageSnapshot().refresh?.busy === false")
    await page.evaluate("stageNext({ hold: true })")
    await page.evaluate("stageLeave()")
    await page.evaluate("stageEnter()")
    await until(page, "stageHeld() === 1")
    await page.evaluate("stageLeave()")
    await page.evaluate("stageEnter()")
    await until(page, "stageSnapshot().refresh?.busy === true")
    record("re-entry mid-flight", { fetches: await count(page) })
    expect(await count(page)).toBe(3)
    await page.evaluate("stageRelease()")
    await until(page, "stageSnapshot().refresh?.busy === false")
    expect(await count(page)).toBe(3)
  } finally { await page.close() }
}, 30_000)

test("several clock ticks with no entry and no Refresh never ask the providers", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    expect(await page.evaluate("stageIntervals()", decodeNumber)).toBeGreaterThan(0)
    for (let tick = 0; tick < 5; tick++) await page.evaluate("stageTick()")
    await page.evaluate("document.dispatchEvent(new Event('visibilitychange')); window.dispatchEvent(new Event('focus')); window.dispatchEvent(new Event('online'))")
    await page.evaluate("new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))) )")
    expect(await page.evaluate("document.querySelector('.usage-head__freshness').textContent", decodeString)).toBe("Some limits are stale")
    expect((await requests(page)).map((entry) => field(entry, "input", "refresh"))).not.toContain(true)
    record("clock ticks and focus", { fetches: await count(page), elapsedClockMinutes: 5 })
  } finally { await page.close() }
}, 30_000)

test("dashboard demand separates local preparation requests from provider section lookups", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    await clickRefresh(page)
    await until(page, "stageRequests().length === 2 && stageSnapshot().refresh?.busy === false")
    await page.evaluate(`document.querySelector('button[aria-label="Sort by Requests"]').click()`)
    await until(page, "stageRequests().length === 3 && stageSnapshot().sections.breakdown.busy === false")
    await leaveAndEnter(page, "{ quota: 'error' }")
    await until(page, "stageSnapshot().sections.quotas.retry === 1")
    await page.evaluate(`[...document.querySelectorAll('.usage-quotas button')].find((button) => button.textContent.trim() === 'Retry').click()`)
    await until(page, "stageRequests().length === 5 && stageSnapshot().sections.quotas.retry === 0")
    const log = await requests(page)
    const inputs = log.map((item) => decodeRecord(item.input))
    const demand = await evaluateJSON(page, "stageQuotaDemand()")
    record("dashboard demand by action", { inputs, demand })
    expect(inputs.map((input) => input.refresh)).toEqual([false, true, false, false, true])
    expect(Object.keys(inputs[2]!).sort()).toEqual(["breakdown", "refresh"])
    expect(inputs[4]).toEqual({ refresh: true })
    expect(demand).toEqual(["lookup", "prepare", "lookup", "lookup", "prepare"].map((kind, index) => ({ request: index + 1, kind })))
  } finally { await page.close() }
}, 30_000)

test("filter changes fetch only the section whose data is not staged", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const sort = (label: string) => page.evaluate(`document.querySelector('button[aria-label="Sort by ${label}"]').click()`)
    await sort("Requests")
    await until(page, "stageRequests().length === 2")
    await until(page, "stageSnapshot().sections.breakdown.busy === false")
    const second = (await requests(page))[1]!
    await sort("Cost")
    await until(page, "stageSnapshot().sections.breakdown.busy === false")
    record("filter changes", { fetches: await count(page), second: second["slots"], returned: summary(await snapshot(page)) })
    expect(second["slots"]).toEqual(["breakdown"])
    expect(field(second, "input", "refresh")).toBe(false)
    expect(await count(page)).toBe(2)
  } finally { await page.close() }
}, 30_000)

test("while the transport is closed staged data stays visible, Refresh is disabled and nothing fetches", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    await page.evaluate("stageLink(false)")
    await until(page, "stageSnapshot().refresh?.disabled === true")
    for (const section of [".usage-quotas", "#usage-breakdown-panel"]) {
      expect(await page.evaluate(`document.querySelector('${section}').textContent`, decodeString)).toContain("Offline · showing the last saved")
    }
    const closed = await snapshot(page)
    record("transport closed", { fetches: await count(page), visible: summary(closed), refresh: field(closed, "refresh") })
    for (const section of sections) expect(content(closed, section)).toBeGreaterThan(0)
    expect(field(closed, "refresh", "disabled")).toBe(true)
    expect(await count(page)).toBe(1)
    expect(await evaluateJSON(page, "stageIncidentRequests()")).toEqual(["dev_fixture"])
    await page.evaluate("stageLink(true)")
    await until(page, "stageRequests().length === 2 && stageSnapshot().refresh?.disabled === false")
    expect(await count(page)).toBe(2)
    expect((await requests(page)).map((entry) => entry.refresh)).toEqual([false, false])
    expect(await evaluateJSON(page, "stageIncidentRequests()")).toEqual(["dev_fixture", "dev_fixture"])
    expect(field(await snapshot(page), "refresh", "disabled")).toBe(false)
  } finally { await page.close() }
}, 30_000)


test("one provider failure retains its windows and the other providers", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    const before = await snapshot(page)
    await leaveAndEnter(page, "{ quota: 'provider-error' }")
    await until(page, "document.querySelector('[data-provider-id=openai] [role=alert]')?.textContent.includes('Synthetic provider failed')")
    const failed = await snapshot(page)
    expect(content(failed, "quotas")).toBe(content(before, "quotas"))
    expect(field(failed, "values", "provider")).toBe(field(before, "values", "provider"))
    expect(field(failed, "sections", "quotas", "retry")).toBe(1)
    await page.evaluate("document.querySelector('[data-provider-id=openai] [role=alert] button').click()")
    await until(page, "stageRequests().length === 3 && !document.querySelector('[data-provider-id=openai] [role=alert]')")
    expect((await requests(page))[2]?.["input"]).toEqual({ refresh: true })
  } finally { await page.close() }
}, 30_000)

test("inventory settlement waits for the current report input without applying a late filter result", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    await leaveAndEnter(page, "{ prepareQuota: true }")
    await until(page, "stageRequests()[1]?.settledAt && stageSnapshot().refresh?.busy === false")
    const changeSort = (label: string) => page.evaluate(`document.querySelector('button[aria-label="Sort by ${label}"]').click()`)
    await page.evaluate("stageNext({ hold: true, fail: true })")
    await changeSort("Requests")
    await until(page, "stageHeld() === 1")
    await page.evaluate("stageNext({ hold: true }); stagePublishQuota('ready'); stageInventoryInvalidated()")
    const whileHeld = await count(page)
    await changeSort("Cost")
    await until(page, "stageHeld() === 2")
    const during = await snapshot(page)
    await page.evaluate("stageRelease(4); stageRelease(3)")
    await until(page, "stageRequests()[3]?.settledAt && stageSnapshot().refresh?.busy === false")
    const inputs = (await requests(page)).slice(2).map((entry) => entry.input)
    const after = await snapshot(page)
    record("quota settlement during report filter", { whileHeld, inputs, during: summary(during), after: summary(after) })
    expect(whileHeld).toBe(3)
    expect(inputs).toEqual([{ breakdown: expect.objectContaining({ sort: "steps" }), refresh: false }, { refresh: false }])
    expect(field(after, "sections", "breakdown", "alerts")).toEqual([])
    expect(content(after, "breakdown")).toBeGreaterThan(0)
    expect(content(after, "quotas")).toBeGreaterThan(0)
  } finally { await page.close() }
}, 30_000)

test("a late settlement for a superseded report input cannot replace current overview or quotas", async () => {
  const page = await browser!.openPage()
  try {
    await open(page, "&live")
    await leaveAndEnter(page, "{ dashboardPreparing: true }")
    await until(page, "stageRequests()[1]?.settledAt && stageSnapshot().refresh?.busy === false")
    const baseline = await snapshot(page)
    await page.evaluate("stageWatch(); stageNext({ hold: true, label: 'Superseded A' }); stageInventoryInvalidated()")
    const started = await page.evaluate("stageNow()", decodeNumber)
    await until(page, "stageHeld() === 1 && stageRequests()[2]?.input.breakdown?.sort === 'cost'")
    await page.evaluate(`stageNext({ label: 'Current B' }); stageNext({ label: 'Current B' }); document.querySelector('button[aria-label="Sort by Requests"]').click()`)
    await until(page, "stageRequests()[3]?.settledAt && stageSnapshot().values.breakdown.includes('Current B')")
    await until(page, "stageRequests()[4]?.settledAt && stageSnapshot().values.providerName === 'Current B' && stageSnapshot().refresh?.busy === false")
    expect(await page.evaluate("stageHeld()", decodeNumber)).toBe(1)
    const before = await snapshot(page)
    await page.evaluate("stageRelease(3)")
    await until(page, "stageRequests()[2]?.settledAt")
    await page.evaluate("new Promise(resolve => requestAnimationFrame(() => resolve(true)))")
    const after = await snapshot(page)
    const log = (await requests(page)).slice(2)
    const inputs = log.map((entry) => decodeRecord(entry.input))
    const previous = inputs[0]!
    const filter = inputs.slice(1).find((input) => input.breakdown !== undefined)
    const settlement = log.slice(1).find((entry) => field(entry.input, "daily") !== undefined)
    const gaps = await blanked(page, started)
    record("superseded settlement input", { inputs, baseline: field(baseline, "values"), before: field(before, "values"), after: field(after, "values"), gaps })
    expect(inputs).toHaveLength(3)
    expect(field(previous, "breakdown", "sort")).toBe("cost")
    expect(previous.refresh).toBe(false)
    expect(filter).toEqual({ breakdown: { ...decodeRecord(previous.breakdown), sort: "steps" }, refresh: false })
    expect(settlement?.input).toEqual({ daily: previous.daily, monthly: previous.monthly, refresh: false })
    expect(field(before, "values", "live")).toContain(`${42.5 + decodeNumber(settlement?.n)} tok/s`)
    expect(field(before, "values", "breakdown")).toContain("Current B")
    expect(after).toEqual(before)
    expect(await page.evaluate("stageTimeline().some(entry => JSON.stringify(entry.state.values).includes('Superseded A'))")).toBe(false)
    expect(gaps).toEqual([])
  } finally { await page.close() }
}, 30_000)

test("a retired device invalidation and delayed quota settlement cannot affect the new scope", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ prepareQuota: true }); stageEnter()")
    await until(page, "stageRequests()[0]?.settledAt && stageSnapshot().refresh?.busy === false")
    await page.evaluate("stageNext({ hold: true, quota: 'error' }); stageInventoryInvalidated()")
    await until(page, "stageHeld() === 1")
    const heldOnOldDevice = await count(page)
    await page.evaluate("stageSwitch()")
    await until(page, "document.querySelector('[data-provider-id=openai] h3')?.textContent.includes('Second machine provider')")
    const before = await snapshot(page)
    await page.evaluate("stageInventoryInvalidated(); stageRelease(2)")
    await until(page, "stageRequests()[1]?.settledAt")
    await page.evaluate("new Promise(resolve => requestAnimationFrame(() => resolve(true)))")
    const log = await requests(page)
    expect(heldOnOldDevice).toBe(2)
    expect(log.map((entry) => [entry.deviceID, field(entry.input, "refresh")])).toEqual([["dev_fixture", false], ["dev_fixture", false], ["dev_other", false]])
    expect(await snapshot(page)).toEqual(before)
  } finally { await page.close() }
}, 30_000)

test("a late response cannot overwrite the new scope's visible data", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    await page.evaluate("stageNext({ hold: true })")
    await clickRefresh(page)
    await until(page, "stageHeld() === 1")
    await page.evaluate("stageSwitch()")
    await until(page, "document.querySelector('[data-provider-id=openai] h3')?.textContent.includes('Second machine provider')")
    const before = await snapshot(page)
    await page.evaluate("stageRelease()")
    await until(page, "stageRequests()[1].settledAt")
    expect(await snapshot(page)).toEqual(before)
    expect((await requests(page)).map((request) => request["deviceID"])).toEqual(["dev_fixture", "dev_fixture", "dev_other"])
  } finally { await page.close() }
}, 30_000)

test("Stats coalesces publications during its first read into one lookup without requesting another refresh", async () => {
  const page = await browser!.openPage()
  try {
    await open(page)
    await page.evaluate(`stageNext({ hold: true }); [...document.querySelectorAll('[aria-label="Usage views"] button')].find(button => button.textContent === 'Stats').click()`)
    await until(page, "stageHeld() === 1")
    await page.evaluate("stageInventoryInvalidated(); stageInventoryInvalidated(); stageRelease()")
    await until(page, "stageRequests().every(entry => entry.settledAt) && !stageSnapshot().refresh.busy")
    const stats = (await requests(page)).filter((entry) => field(entry, "input", "daily", "limit") === 1)
    expect(stats.map((entry) => field(entry, "input", "refresh"))).toEqual([false, false])
  } finally { await page.close() }
}, 30_000)

test("a missing section gets its own three attempts once dashboard preparation finishes", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate(`stageNext({ dashboardPreparing: true }); for (let n = 0; n < 4; n++) stageNext({ omitMonthly: true }); stageEnter()`)
    await until(page, "stageSnapshot().sections.monthly.retry === 1 && stageSnapshot().refresh.busy === false")
    const log = await requests(page)
    expect(log.map(entry => entry.slots)).toEqual([
      ["daily", "monthly", "breakdown"], ["daily", "monthly", "breakdown"], ["monthly"], ["monthly"], ["monthly"],
    ])
    expect(log.every(entry => entry.refresh === false)).toBe(true)
    const state = await snapshot(page)
    expect(placeholders(state, "monthly")).toBe(0)
    expect(content(state, "daily")).toBe(30)
    expect(content(state, "breakdown")).toBe(25)
    await page.evaluate("stageUsagePublished()")
    await settled(page)
    expect(await count(page)).toBe(6)
    expect(field(await snapshot(page), "sections", "monthly", "retry")).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("repeated preparing reports preserve retry budget across loading, stop after 3 retries with actionable retry, recover manually, never refetch quota-only, and clean up on scope switch", async () => {
  const page = await browser!.openPage()
  try {
    await enterManually(page)
    await page.evaluate("stageNext({ omitBreakdown: true }); stageNext({ omitBreakdown: true }); stageNext({ omitBreakdown: true }); stageNext({ omitBreakdown: true }); stageEnter()")
    await until(page, "stageRequests().length === 4 && stageRequests()[3]?.settledAt && stageSnapshot().sections.breakdown.retry === 1 && stageSnapshot().sections.breakdown.busy === false", 12_000)
    await Bun.sleep(600)
    const afterExhaustion = await snapshot(page)
    const exhaustedRequests = await requests(page)
    expect(exhaustedRequests).toHaveLength(4)
    expect(exhaustedRequests.map((entry) => field(entry, "input", "refresh"))).toEqual([false, false, false, false])
    expect(exhaustedRequests.slice(1).map((entry) => entry["slots"])).toEqual([["breakdown"], ["breakdown"], ["breakdown"]])
    expect(field(afterExhaustion, "sections", "breakdown", "busy")).toBe(false)
    expect(placeholders(afterExhaustion, "breakdown")).toBe(0)
    expect(field(afterExhaustion, "sections", "breakdown", "retry")).toBe(1)

    expect(await page.evaluate(`document.querySelector('#usage-breakdown-panel [role="status"]')?.textContent`)).toContain("Still preparing breakdown.")
    await page.evaluate("document.querySelector('#usage-breakdown-panel button')?.click()")
    await until(page, "stageRequests().length === 5 && stageRequests()[4]?.settledAt && stageSnapshot().sections.breakdown.content > 0 && stageSnapshot().sections.breakdown.retry === 0")
    const recoveredRequests = await requests(page)
    expect(recoveredRequests).toHaveLength(5)
    expect(field(recoveredRequests[4], "input", "refresh")).toBe(true)
    expect(recoveredRequests[4]?.["slots"]).toEqual(["breakdown"])

    await leaveAndEnter(page, "{ prepareQuota: true }")
    await until(page, "stageRequests().length === 6 && stageRequests()[5]?.settledAt && stageSnapshot().refresh?.busy === false")
    await Bun.sleep(450)
    expect(await count(page)).toBe(6)

    await leaveAndEnter(page, "{ omitBreakdown: true }")
    await until(page, "stageRequests().length === 7 && stageRequests()[6]?.settledAt")
    await page.evaluate("stageSwitch()")
    await until(page, "document.querySelector('[data-provider-id=openai] h3')?.textContent.includes('Second machine provider') && stageSnapshot().sections.breakdown.content > 0")
    await Bun.sleep(450)
    const finalRequests = await requests(page)
    expect(finalRequests.slice(6).map((entry) => [entry["deviceID"], field(entry, "input", "refresh")])).toEqual([["dev_fixture", false], ["dev_other", false]])
  } finally { await page.close() }
}, 30_000)
