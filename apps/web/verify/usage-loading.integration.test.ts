import { afterAll, beforeAll, expect, test, setDefaultTimeout } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4197
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

setDefaultTimeout(60_000)

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 60; index++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(browserPath, 1440, 1000)
})
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

for (const [outcome, copy] of [["unsupported", "Update YCoding"], ["error", "Recorded consumption · Backend"], ["empty", "No recorded consumption"]]) test(`Usage settles every region when the forecast is ${outcome}`, async () => {
  const page = await browser!.openPage()
  try {
    const started = performance.now()
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage&latency=100&usageForecast=${outcome}`)
    const settled = await page.evaluate(`new Promise((resolve, reject) => {
      const start = performance.now();
      const timer = setTimeout(() => { observer.disconnect(); reject(new Error('Usage did not settle: ' + document.body.innerText.slice(-600))); }, 30000);
      const inspect = () => {
        const page = document.querySelector('.route-panel:not([inert]) .usage-page');
        const consumption = page?.querySelector('[aria-label="Recorded token consumption"]');
        if (!consumption?.textContent.includes(${JSON.stringify(copy)}) || (${JSON.stringify(outcome)} !== 'unsupported' && (!page.querySelector('.usage-provider') || !page.querySelector('.usage-tile')))) return;
        const placeholders = page.querySelectorAll('.loading-placeholder').length;
        if (placeholders > 0) return;
        clearTimeout(timer); observer.disconnect(); resolve({ text: consumption.textContent, elapsed: performance.now() - start, placeholders });
      };
      const observer = new MutationObserver(inspect); observer.observe(document.body, { childList: true, subtree: true, characterData: true }); inspect();
    })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, text: (decodeString)(record["text"]), elapsed: (decodeNumber)(record["elapsed"]), placeholders: (decodeNumber)(record["placeholders"]) } })
    expect(performance.now() - started).toBeLessThan(30_000)
    expect(settled.placeholders).toBe(0)
    expect(settled.text).toContain("Recorded consumption")
    expect(settled.text).toContain(copy!)
    expect(settled.text).not.toContain("unreported")
  } finally { await page.close() }
}, 30_000)

test("Usage reports a failed dashboard envelope as section errors with Retry and no loading regions", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage&usageDashboard=error`)
    const shown = await page.evaluate(`new Promise((resolve, reject) => {
      const timer = setTimeout(() => { observer.disconnect(); reject(new Error('Usage error did not render: ' + document.body.innerText.slice(-600))); }, 10000);
      const inspect = () => {
        const page = document.querySelector('.route-panel:not([inert]) .usage-page');
        const alert = page?.querySelector('.usage-quotas [role="alert"]');
        if (!alert?.textContent.includes('Synthetic dashboard failure') || page.querySelectorAll('.loading-placeholder').length > 0) return;
        clearTimeout(timer); observer.disconnect();
        resolve({ alert: alert.textContent, placeholders: 0, retry: [...alert.querySelectorAll('button')].some((button) => button.textContent === 'Retry'), tiles: page.querySelectorAll('.usage-tile:not(.incidents__panel .usage-tile)').length });
      };
      const observer = new MutationObserver(inspect); observer.observe(document.body, { childList: true, subtree: true, characterData: true }); inspect();
    })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, alert: (decodeString)(record["alert"]), placeholders: (decodeNumber)(record["placeholders"]), retry: (decodeBoolean)(record["retry"]), tiles: (decodeNumber)(record["tiles"]) } })
    expect(shown.retry).toBe(true)
    expect(shown.tiles).toBe(0)
  } finally { await page.close() }
}, 30_000)

test("Usage labels Preparing in each missing section and settles it without a Refresh", async () => {
  const page = await browser!.openPage()
  try {
    await page.injectOnNewDocument(`new MutationObserver(() => { if (document.querySelector('.usage-quotas .loading-placeholder')?.textContent.includes('Preparing')) window.__sawPreparing = true }).observe(document, { childList: true, subtree: true, characterData: true })`)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage&usageDashboard=preparing`)
    const shown = await page.evaluate(`new Promise((resolve, reject) => {
      const timer = setTimeout(() => { observer.disconnect(); reject(new Error('Usage did not become ready: ' + document.body.innerText.slice(-600))); }, 20000);
      const inspect = () => {
        const page = document.querySelector('.route-panel:not([inert]) .usage-page');
        if (!page?.querySelector('.usage-provider') || !page.querySelector('.usage-tile') || page.textContent.includes('Preparing usage')) return;
        clearTimeout(timer); observer.disconnect();
        resolve({ sawPreparing: window.__sawPreparing === true, usageOperations: window.requestLog.map((entry) => entry.operation).filter((operation) => operation.startsWith('usage.')) });
      };
      const observer = new MutationObserver(inspect); observer.observe(document.body, { childList: true, subtree: true, characterData: true }); inspect();
    })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, sawPreparing: (decodeBoolean)(record["sawPreparing"]), usageOperations: (decodeArray(decodeString))(record["usageOperations"]) } })
    expect(shown.sawPreparing).toBe(true)
    expect(shown.usageOperations).toEqual(["usage.dashboard", "usage.dashboard"])
  } finally { await page.close() }
}, 40_000)

test("Usage shows reports that stay in preparation for 20 s within 10 s of their being ready, without a Refresh", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage&usageDashboard=preparing&preparingMs=20000`)
    const shown = await page.evaluate(`new Promise((resolve, reject) => {
      const start = Date.now();
      const timer = setTimeout(() => { observer.disconnect(); reject(new Error('Usage did not become ready: ' + document.body.innerText.slice(-600))); }, 30000);
      const inspect = () => {
        const page = document.querySelector('.route-panel:not([inert]) .usage-page');
        if (!page?.querySelector('.usage-provider') || !page.querySelector('.usage-tile') || page.textContent.includes('Preparing usage')) return;
        clearTimeout(timer); observer.disconnect();
        resolve({ elapsed: Date.now() - start, reads: window.requestLog.filter((entry) => entry.operation === 'usage.dashboard').length, at: window.requestLog.filter((entry) => entry.operation === 'usage.dashboard').map((entry) => entry.at).join(',') });
      };
      const observer = new MutationObserver(inspect); observer.observe(document.body, { childList: true, subtree: true, characterData: true }); inspect();
    })`, (value: unknown) => { const record = decodeRecord(value); return { elapsed: decodeNumber(record["elapsed"]), reads: decodeNumber(record["reads"]), at: decodeString(record["at"]) } })
    expect(shown.elapsed).toBeGreaterThan(15_000)
    expect(shown.elapsed).toBeLessThan(30_000)
    const times = shown.at.split(",").map(Number)
    expect(Math.max(...times.slice(1).map((time, index) => time - times[index]!))).toBeLessThanOrEqual(10_000)
    expect(shown.reads).toBeLessThanOrEqual(7)
  } finally { await page.close() }
}, 45_000)

for (const scheme of ["dark", "light"] as const) for (const width of [390, 1440]) test(`Usage shows whole-window pace beside the recent forecast at ${width}px in ${scheme}`, async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(width, 900)
    await page.setColorScheme(scheme)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=usage&usageForecast=pace&theme=system`)
    const shown = await page.evaluate(`new Promise((resolve, reject) => {
      const timer = setTimeout(() => { observer.disconnect(); reject(new Error('Pace did not render: ' + document.body.innerText.slice(-600))); }, 10000);
      const inspect = () => {
        const page = document.querySelector('.route-panel:not([inert]) .usage-page');
        const labels = [...(page?.querySelectorAll('.usage-quota-pace') ?? [])];
        if (labels.length !== 3) return;
        clearTimeout(timer); observer.disconnect();
        const scroller = page.closest('.workspace__scroll') ?? document.scrollingElement;
        resolve({
          theme: document.documentElement.dataset.theme,
          labels: labels.map((label) => label.textContent),
          colors: labels.map((label) => getComputedStyle(label).color),
          recent: labels.map((label) => label.parentElement.textContent),
          openRouterPace: page.querySelectorAll('[data-provider-id="openrouter"] .usage-quota-pace').length,
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth || scroller.scrollWidth > scroller.clientWidth,
        });
      };
      const observer = new MutationObserver(inspect); observer.observe(document.body, { childList: true, subtree: true, characterData: true }); inspect();
    })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, theme: (decodeString)(record["theme"]), labels: (decodeArray(decodeString))(record["labels"]), colors: (decodeArray(decodeString))(record["colors"]), recent: (decodeArray(decodeString))(record["recent"]), openRouterPace: (decodeNumber)(record["openRouterPace"]), overflow: (decodeBoolean)(record["overflow"]) } })
    expect(shown.theme).toBe(scheme)
    expect(shown.labels).toHaveLength(3)
    expect(shown.labels[0]).toBe("Pace: Ahead")
    expect(shown.labels[1]).toBe("Pace: Cutting it close")
    expect(shown.labels[2]).toStartWith("Pace: Will run out ")
    expect(new Set(shown.colors).size).toBe(3)
    expect(shown.recent[0]).toContain("run-out ")
    expect(shown.recent[0]).toContain("medium evidence")
    expect(shown.openRouterPace).toBe(0)
    expect(shown.overflow).toBe(false)
  } finally { await page.close() }
}, 30_000)
