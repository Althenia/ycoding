import { freePort } from "./free-port"
import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, type Page } from "./cdp"

let port = 0
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

async function ready() {
  return fetch(`http://127.0.0.1:${port}/verify/changes-diff-fixture.html`).then((r) => r.ok, () => false)
}

async function waitFor(page: Page, expression: string) {
  for (let i = 0; i < 60; i += 1) {
    if (await page.evaluate(`Boolean(${expression})`)) return
    await Bun.sleep(50)
  }
  throw new Error(`Timed out waiting for: ${expression}`)
}

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 80 && !(await ready()); i += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Changes/diff fixture server did not start")
  browser = await launchBrowser(executable, 1363, 936)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

test("Compare revisions (#97) switches Captured/Working/Branch with keyboard, toggles Split/Unified, and avoids overflow at 1363 and 375", async () => {
  for (const [width, height] of [[1363, 936], [375, 812]] as const) for (const theme of ["light", "dark"] as const) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/changes-diff-fixture.html?theme=${theme}`)
      await waitFor(page, `document.querySelector('.diff-compare') !== null`)

      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('.diff-compare [role="tab"][aria-selected="true"]').textContent.trim()`)).toBe("Captured")

      const splitCols = await page.evaluate(`getComputedStyle(document.querySelector('.diff-compare__split')).gridTemplateColumns.split(' ').length`)
      expect(splitCols).toBe(width > 540 ? 2 : 1)

      await page.evaluate(`document.querySelector('.diff-compare [role="radio"][data-layout="Unified"]').click()`)
      await waitFor(page, `document.querySelector('.diff-compare[data-layout="Unified"]') !== null`)
      expect(await page.evaluate(`document.querySelector('.diff-compare__unified') !== null`)).toBe(true)

      await page.evaluate(`(() => { const tab = document.querySelector('.diff-compare [role="tab"][data-revision="captured"]'); tab.focus(); tab.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })); })()`)
      await waitFor(page, `document.querySelector('.diff-compare [role="tab"][data-revision="working"][aria-selected="true"]') !== null`)
      expect(await page.evaluate(`document.querySelector('.diff-compare').textContent.includes('1 file changed')`)).toBe(true)

      await page.evaluate(`(() => { const tab = document.querySelector('.diff-compare [role="tab"][data-revision="working"]'); tab.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true })); })()`)
      await waitFor(page, `document.querySelector('.diff-compare [role="tab"][data-revision="branch"][aria-selected="true"]') !== null`)
      expect(await page.evaluate(`document.querySelector('.diff-compare').textContent.includes('Branch diff not read.')`)).toBe(true)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally {
      await page.close()
    }
  }
}, 60_000)

test("Restore changes (#98) refuses while unavailable, confirms before Undo, sends it once, offers Redo, and does not replay an unknown outcome", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/changes-diff-fixture.html?restore=unavailable`)
    await waitFor(page, `document.querySelector('.changes-restore') !== null`)
    expect(await page.evaluate(`document.querySelector('[data-action="review-restore"]').disabled`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.changes-restore').textContent.includes('Reconnect to the device')`)).toBe(true)

    await page.evaluate(`window.__setRestoreMode('ok')`)
    await waitFor(page, `!document.querySelector('[data-action="review-restore"]').disabled`)
    await page.evaluate(`document.querySelector('[data-action="review-restore"]').click()`)
    await waitFor(page, `document.querySelector('dialog[open]') !== null`)
    expect(await page.evaluate(`document.querySelector('dialog[open]').textContent.includes('VoicePreview.tsx') && document.querySelector('dialog[open]').textContent.includes('meeting.css')`)).toBe(true)
    await page.evaluate(`document.querySelector('dialog[open] [data-action="cancel-restore"]').click()`)
    await waitFor(page, `document.querySelector('dialog[open]') === null`)
    expect(await page.evaluate(`window.__diffLog.filter(e => e.event === 'undo' || e.event === 'redo').length`)).toBe(0)

    await page.evaluate(`document.querySelector('[data-action="review-restore"]').click()`)
    await waitFor(page, `document.querySelector('dialog[open] [data-action="confirm-restore"]') !== null`)
    await page.evaluate(`(() => { const btn = document.querySelector('dialog[open] [data-action="confirm-restore"]'); btn.click(); btn.click(); })()`)
    await waitFor(page, `document.querySelector('[data-action="redo-restore"]') !== null && !document.querySelector('[data-action="redo-restore"]').disabled`)
    expect(await page.evaluate(`window.__diffLog.filter(e => e.event === 'undo').length`)).toBe(1)

    await page.evaluate(`document.querySelector('[data-action="redo-restore"]').click()`)
    await waitFor(page, `document.querySelector('[data-action="review-restore"]') !== null && !document.querySelector('[data-action="review-restore"]').disabled`)
    expect(await page.evaluate(`window.__diffLog.filter(e => e.event === 'redo').length`)).toBe(1)

    await page.evaluate(`window.__setRestoreMode('unknown')`)
    await page.evaluate(`document.querySelector('[data-action="review-restore"]').click()`)
    await waitFor(page, `document.querySelector('dialog[open] [data-action="confirm-restore"]') !== null`)
    await page.evaluate(`document.querySelector('dialog[open] [data-action="confirm-restore"]').click()`)
    await waitFor(page, `document.querySelector('.changes-restore [role="alert"]')?.textContent.includes('Outcome unknown') === true`)
    await Bun.sleep(150)
    expect(await page.evaluate(`window.__diffLog.filter(e => e.event === 'undo').length`)).toBe(2)
  } finally {
    await page.close()
  }
}, 40_000)

test("Review changes (#22) toggles Mark reviewed/Undo/Needs work, prevents double submit, and retires stale marks when patchHash changes", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/changes-diff-fixture.html`)
    await waitFor(page, `document.querySelector('.review-changes') !== null`)
    expect(await page.evaluate(`document.querySelector('.review-changes').textContent.includes('not synced to the machine')`)).toBe(true)

    await page.evaluate(`(() => { const btn = document.querySelector('[data-review-file="src/VoicePreview.tsx"] [data-action="mark-reviewed"]'); btn.click(); btn.click(); })()`)
    await waitFor(page, `document.querySelector('[data-review-file="src/VoicePreview.tsx"] [data-action="undo-review"]') !== null`)
    expect(await page.evaluate(`window.__diffLog.filter(e => e.event === 'review' && e.status === 'reviewed').length`)).toBe(1)

    await page.evaluate(`document.querySelector('[data-review-file="src/VoicePreview.tsx"] [data-action="undo-review"]').click()`)
    await waitFor(page, `document.querySelector('[data-review-file="src/VoicePreview.tsx"] [data-action="mark-reviewed"]') !== null`)

    await page.evaluate(`document.querySelector('[data-review-file="src/VoicePreview.tsx"] [data-action="mark-reviewed"]').click()`)
    await waitFor(page, `document.querySelector('[data-review-file="src/VoicePreview.tsx"] [data-review-status="reviewed"]') !== null`)

    await page.evaluate(`window.__bumpPatchHash()`)
    await waitFor(page, `document.querySelector('[data-review-file="src/VoicePreview.tsx"] [data-review-stale="true"]') !== null`)
    expect(await page.evaluate(`document.querySelector('[data-review-file="src/VoicePreview.tsx"] [data-action="mark-reviewed"]') !== null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('[data-review-file="src/meeting.css"] [data-review-stale="true"]') === null`)).toBe(true)
  } finally {
    await page.close()
  }
}, 40_000)

test("revoking restore availability before confirmation or during commit never dispatches a second effect", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/changes-diff-fixture.html`)
    await waitFor(page, `document.querySelector('[data-action="review-restore"]') !== null`)
    await page.evaluate(`document.querySelector('[data-action="review-restore"]').click()`)
    await waitFor(page, `document.querySelector('dialog[open]') !== null`)
    await page.evaluate(`window.__setRestoreMode('unavailable'); document.querySelector('[data-action="confirm-restore"]')?.click()`)
    expect(await page.evaluate(`window.__diffLog.filter(e => e.event === 'undo').length`)).toBe(0)
    await page.evaluate(`window.__setRestoreMode('ok'); document.querySelector('[data-action="review-restore"]').click()`)
    await waitFor(page, `document.querySelector('dialog[open]') !== null`)
    await page.evaluate(`document.querySelector('[data-action="confirm-restore"]').click(); document.querySelector('[data-action="cancel-restore"]')?.click()`)
    await waitFor(page, `document.querySelector('[data-action="redo-restore"]') !== null`)
    expect(await page.evaluate(`window.__diffLog.filter(e => e.event === 'undo').map(e => e.event)`)).toEqual(["undo"])
    await page.evaluate(`window.__setRestoreMode('unavailable'); document.querySelector('[data-action="redo-restore"]')?.click()`)
    expect(await page.evaluate(`window.__diffLog.filter(e => e.event === 'redo').length`)).toBe(0)
  } finally {
    await page.close()
  }
}, 20_000)
