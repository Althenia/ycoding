import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeString, launchBrowser, type Page } from "./cdp"

const port = Number(process.env.USAGE_FRESHNESS_PORT ?? 4811)
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 150; index++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/usage-staged-fixture.html`).then((response) => response.ok, () => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(browserPath, 1440, 1000)
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const url = (query: string) => `http://127.0.0.1:${port}/verify/usage-staged-fixture.html?${query}`
const status = (page: Page) => page.evaluate("document.querySelector('.usage-head__freshness')?.textContent?.trim() ?? ''", decodeString)
const until = async (page: Page, expression: string, limit = 10_000) => {
  const started = performance.now()
  while (performance.now() - started < limit) {
    if (await page.evaluate(`typeof window.stageSnapshot === 'function' && Boolean(${expression})`) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out: ${expression}; status "${await status(page)}"`)
}
const ready = `(() => { const s = stageSnapshot().sections; return ["quotas", "spend", "daily", "monthly", "consumption", "breakdown"].every((name) => s[name].content > 0) })() && document.querySelector('.usage-head__freshness').textContent.trim() === 'Some limits are stale'`
const enter = async (page: Page, plan: string) => { await page.evaluate(`stageLeave(); stageNext(${plan}); stageEnter()`) }
const savedTime = async (page: Page) => {
  await page.evaluate("stageLink(false)")
  await until(page, "document.querySelector('.usage-head__freshness').textContent.startsWith('Offline')")
  const offline = await status(page)
  const time = /^Offline · showing usage from (.+)$/.exec(offline)?.[1]
  if (time === undefined) throw new Error(`Offline status named no sample time: ${offline}`)
  return time
}

test("a retained report with another section still preparing shows the oldest retained sample time", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(url("refresh-cycle"))
    await until(page, ready)
    await enter(page, "{ omitMonthly: true }")
    await until(page, "document.querySelector('.usage-head__freshness').textContent.includes('still being prepared')")
    const shown = await status(page)
    const time = await savedTime(page)
    expect(time).toMatch(/\d{1,2}:\d{2}/)
    expect(shown).toBe(`Reports are still being prepared on this machine · showing usage from ${time} · Refresh to read them again`)
  } finally { await page.close() }
}, 40_000)

test("a first read with one section missing dates the sections that arrived", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(url("refresh-cycle&manual-enter"))
    await until(page, "typeof window.stageEnter === 'function'")
    await page.evaluate("stageNext({ omitMonthly: true }); stageEnter()")
    await until(page, "document.querySelector('.usage-head__freshness').textContent.includes('still being prepared')")
    const shown = await status(page)
    const time = await savedTime(page)
    expect(shown).toBe(`Reports are still being prepared on this machine · showing usage from ${time} · Refresh to read them again`)
  } finally { await page.close() }
}, 40_000)

test("a first read where nothing has arrived has no sample to date and shows no time", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(url("refresh-cycle&manual-enter"))
    await until(page, "typeof window.stageEnter === 'function'")
    await page.evaluate("stageNext({ dashboardPreparing: true }); stageEnter()")
    await until(page, "document.querySelector('.usage-head__freshness').textContent.includes('still being prepared')")
    const shown = await status(page)
    expect(shown).toBe("Reports are still being prepared on this machine. Refresh to read them again.")
    expect(shown).not.toMatch(/Updated|showing usage from|\d{1,2}:\d{2}/)
  } finally { await page.close() }
}, 40_000)

test("while offline the retained report names its real sample time", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(url("refresh-cycle"))
    await until(page, ready)
    expect(await savedTime(page)).toMatch(/\d{1,2}:\d{2}/)
  } finally { await page.close() }
}, 40_000)

test("an unrelated stale limit does not hide a failed section, which names its cause and the saved sample time", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(url("refresh-cycle"))
    await until(page, ready)
    expect(await status(page)).toBe("Some limits are stale")
    await enter(page, "{ fail: true }")
    await until(page, "document.querySelector('.usage-head__freshness').textContent.includes('Latest read failed')")
    const shown = await status(page)
    const time = await savedTime(page)
    expect(shown).toContain("Synthetic usage failure")
    expect(shown).toContain(`showing usage from ${time}`)
    expect(shown).toEndWith("Retry to refresh")
    expect(shown).not.toContain("Some limits are stale")
  } finally { await page.close() }
}, 40_000)
