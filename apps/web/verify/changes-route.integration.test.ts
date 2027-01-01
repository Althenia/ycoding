import { freePort } from "./free-port"
import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, type Page } from "./cdp"
import { idle } from "./phone-connected-actions"

let port = 0
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

async function ready() {
  return fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((r) => r.ok, () => false)
}

async function waitFor(page: Page, expression: string) {
  for (let i = 0; i < 400; i += 1) {
    if (await page.evaluate(`Boolean(${expression})`)) return
    await Bun.sleep(60)
  }
  throw new Error(`Timed out waiting for: ${expression}`)
}

async function openChanges(page: Page, width = 1363, height = 936) {
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&acceptedPreview=1`)
  await waitFor(page, `document.querySelector('.top-bar') !== null && document.querySelector('.workspace__scroll') !== null`)
  await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding:open-companion', { detail: 'changes' }))`)
  await waitFor(page, `document.querySelector('.focus-changes') !== null`)
}

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 80 && !(await ready()); i += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite remote fixture did not start")
  browser = await launchBrowser(executable, 1363, 936)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

test("integrated remote route wires FocusChanges sections for screens 21, 22, 96, 97, and 98 with real scoped files and no fake remote outcomes", async () => {
  const page = await browser!.openPage()
  try {
    await openChanges(page, 1363, 936)
    expect(await page.evaluate(`document.querySelector('.focus-changes')?.getAttribute('data-active-section')`)).toBe("changes")
    expect(await page.evaluate(`document.querySelectorAll('.focus-changes [data-changes-section]').length`)).toBe(4)

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 97 }))`)
    await waitFor(page, `document.querySelector('.focus-changes[data-active-section="compare"] .diff-compare') !== null`)
    await page.evaluate(`document.querySelector('.diff-compare [role="tab"][data-revision="working"]').click()`)
    await waitFor(page, `document.querySelector('.diff-compare')?.textContent?.includes('The diff could not be read') === true`)
    await page.evaluate(`document.querySelector('.diff-compare [role="tab"][data-revision="captured"]').click()`)
    await waitFor(page, `document.querySelector('.diff-compare')?.textContent?.includes('file') === true || document.querySelector('.diff-compare')?.textContent?.includes('No file changes') === true`)

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 22 }))`)
    await waitFor(page, `document.querySelector('.focus-changes[data-active-section="review"] .review-changes') !== null`)
    expect(await page.evaluate(`document.querySelector('.review-changes')?.textContent?.includes('not synced to the machine') === true`)).toBe(true)

    await waitFor(page, `document.querySelector('[data-review-file="src/remote/store.ts"] [data-action="mark-reviewed"]') !== null`)
    await page.evaluate(`document.querySelector('[data-review-file="src/remote/store.ts"] [data-action="mark-reviewed"]').click()`)
    await waitFor(page, `document.querySelector('[data-review-file="src/remote/store.ts"] [data-review-status="reviewed"]') !== null`)
    await page.evaluate(`document.querySelector('.focus-changes [data-changes-section="changes"]').click()`)
    await waitFor(page, `document.querySelector('.focus-changes[data-active-section="changes"]') !== null`)
    await page.evaluate(`document.querySelector('.focus-changes [data-changes-section="review"]').click()`)
    await waitFor(page, `document.querySelector('[data-review-file="src/remote/store.ts"] [data-review-status="reviewed"]') !== null`)
    await page.evaluate(`document.querySelector('[data-review-file="src/remote/store.ts"] [data-action="undo-review"]').click()`)
    await waitFor(page, `document.querySelector('[data-review-file="src/remote/store.ts"] [data-action="mark-reviewed"]') !== null`)

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 98 }))`)
    await waitFor(page, `document.querySelector('.focus-changes[data-active-section="restore"] .changes-restore') !== null`)
    expect(await page.evaluate(`document.querySelector('.changes-restore [data-action="review-restore"]').disabled`)).toBe(false)
    expect(await page.evaluate(`document.querySelector('.changes-restore')?.textContent?.includes('Undo the changes from this turn') === true`)).toBe(true)

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 96 }))`)
    await waitFor(page, `document.querySelector('.workspace-files') !== null && document.querySelector('.focus-changes') === null`)

    await page.evaluate(`location.hash = '#screen/21'`)
    await waitFor(page, `document.querySelector('.focus-changes[data-active-section="changes"] .focus-workspace-files')?.open === false && document.querySelector('.workspace-files') === null`)
    expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
  } finally {
    await page.close()
  }
}, 60_000)

test("#21 and #22 title the active Changes section in both headers without changing the companion identity", async () => {
  const page = await browser!.openPage()
  const headings = `(() => {
    const panel = document.querySelector('#session-companion-panel:not([inert])')
    return [panel.querySelector('.reader-panel__bar h2').textContent.trim(), panel.querySelector('.rl-pane-kicker').textContent.trim(),
      panel.getAttribute('aria-label'), panel.querySelectorAll('[aria-label="Close Session companion"]').length]
  })()`
  try {
    await openChanges(page)
    for (const width of [1363, 950]) {
      await page.setViewport(width, 816)
      for (const [screen, section, title] of [[21, "changes", "Changes"], [22, "review", "Review"]] as const) {
        await page.evaluate(`location.hash = '#screen/${screen}'`)
        await waitFor(page, `document.querySelector('#session-companion-panel .focus-changes[data-active-section="${section}"]')`)
        await idle(page)
        expect(await page.evaluate(headings)).toEqual([title, title, "Session companion", 1])
      }
      await page.evaluate(`document.querySelector('.focus-changes__more summary').click()`)
      await page.evaluate(`document.querySelector('[data-changes-section="changes"]').focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      expect(await page.evaluate(headings)).toEqual(["Changes", "Changes", "Session companion", 1])
      await page.evaluate(`document.querySelector('.focus-changes__more summary').click()`)
    }
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("#97 and #98 use the Files & results suite, retain the Session and require confirmation for Undo", async () => {
  const page = await browser!.openPage()
  const active = `.suite-page[aria-label="Files & results"]`
  const status = `(() => {
    const suite = document.querySelector('${active}')
    return [suite?.querySelector('.preferences__heading h1')?.textContent, suite?.querySelector('.preferences__rail [aria-current=page]')?.innerText.trim(),
      !!suite?.querySelector('#session-companion-panel[aria-label="Session companion"] .focus-changes'), document.querySelectorAll('.focus-changes').length,
      document.querySelectorAll('#opsNav').length, new URLSearchParams(location.search).get('session_id'), document.documentElement.scrollWidth - innerWidth]
  })()`
  try {
    await openChanges(page)
    await page.evaluate(`location.hash = '#screen/97'`)
    await waitFor(page, `document.querySelector('.diff-compare')`)
    await idle(page)
    expect(await page.evaluate(status)).toEqual(["Compare revisions", "Compare revisions", true, 1, 0, "ses_fixture", 0])
    await page.evaluate(`document.querySelector('.diff-compare [data-revision=working]').click()`)
    await waitFor(page, `document.querySelector('.diff-compare').innerText.includes('The diff could not be read')`)
    await page.evaluate(`document.querySelector('.diff-compare [data-revision=captured]').click()`)
    await page.evaluate(`document.querySelector('.diff-compare [data-action=open-restore]').focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await waitFor(page, `location.hash === '#screen/98' && document.querySelector('.changes-restore [data-action=review-restore]:enabled')`)
    await page.setViewport(950, 816)
    await idle(page)
    expect(await page.evaluate(status)).toEqual(["Restore changes", "Restore changes", true, 1, 0, "ses_fixture", 0])
    await page.evaluate(`document.querySelector('.changes-restore [data-action=review-restore]').focus()`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await waitFor(page, `document.querySelector('dialog:modal')`)
    await page.pressEscape()
    await waitFor(page, `!document.querySelector('dialog[open]')`)
    await idle(page)
    expect(await page.evaluate(`document.activeElement.matches('[data-action=review-restore]')`)).toBe(true)
    expect(await page.evaluate(`window.requestLog.filter(row => row.operation.startsWith('session.revert.'))`)).toEqual([])
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 55_000)

test("a file marked reviewed that changes again in a later turn is no longer shown as reviewed", async () => {
  const page = await browser!.openPage()
  const file = '[data-review-file="src/remote/store.ts"]'
  try {
    await openChanges(page, 950, 816)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 22 }))`)
    await waitFor(page, `document.querySelector('${file} [data-action="mark-reviewed"]') !== null`)
    await page.evaluate(`document.querySelector('${file} [data-action="mark-reviewed"]').click()`)
    await waitFor(page, `document.querySelector('${file} [data-review-status="reviewed"]') !== null`)
    await page.evaluate(`window.remoteChangedAgain = true; [...document.querySelectorAll('.focus-changes button')].find((button) => button.textContent.trim() === 'Refresh').click()`)
    await waitFor(page, `document.querySelectorAll('${file}').length === 2`)
    expect(await page.evaluate(`document.querySelectorAll('.review-changes [data-review-status="reviewed"]').length`)).toBe(0)
    expect(await page.evaluate(`document.querySelectorAll('${file} [data-action="mark-reviewed"]').length`)).toBe(2)
    expect(await page.evaluate(`document.querySelector('.review-changes [data-review-stale="true"]')?.textContent?.includes('changed since review') === true`)).toBe(true)
  } finally {
    await page.close()
  }
}, 60_000)

test("an untitled Session reads as New session in the header and nowhere shows its timestamp", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(950, 816)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&unnamed=1`)
    await waitFor(page, `document.querySelector('.top-bar:not([inert]) .top-bar__title')?.textContent?.includes('session') === true`)
    expect(await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__title').textContent`)).toBe("New session")
    expect(await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').getAttribute('aria-label').includes('2026-12-26T')`)).toBe(false)
    expect(await page.evaluate(`document.body.innerText.includes('2026-12-26T')`)).toBe(false)
  } finally {
    await page.close()
  }
}, 60_000)

test("Team review button in ReviewChangesPanel dispatches existing ycoding:open-companion review event", async () => {
  const page = await browser!.openPage()
  try {
    await openChanges(page, 1363, 936)
    await page.evaluate(`window.__seenReviewEvent = false; window.addEventListener('ycoding:open-companion', (e) => { if (e.detail === 'review') window.__seenReviewEvent = true; })`)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 22 }))`)
    await waitFor(page, `document.querySelector('.review-changes [data-action="team-review"]') !== null`)
    await page.evaluate(`document.querySelector('.review-changes [data-action="team-review"]').click()`)
    expect(await page.evaluate(`window.__seenReviewEvent === true`)).toBe(true)
  } finally {
    await page.close()
  }
}, 40_000)

test("workspace navigation opens the selected Session tree, a subfolder and the captured comparison without changing the machine", async () => {
  const page = await browser!.openPage()
  try {
    await openChanges(page)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 96 }))`)
    await waitFor(page, `document.querySelector('.workspace-files [title="docs"]') !== null`)
    await page.evaluate(`document.querySelector('.workspace-files [title="docs"]').click()`)
    await waitFor(page, `document.querySelector('.workspace-files [title="docs/README.md"]') !== null`)
    await page.evaluate(`document.querySelector('.workspace-files [title="docs/README.md"]').click()`)
    await waitFor(page, `document.querySelector('.workspace-files__preview')?.getAttribute('aria-label') === 'Preview of docs/README.md'`)
    await page.evaluate(`Array.from(document.querySelectorAll('.workspace-files button')).find(b => b.textContent.trim() === 'View changes').click()`)
    await waitFor(page, `document.querySelector('.focus-changes[data-active-section="changes"] [data-action="open-review"]') !== null`)
    expect(await page.evaluate(`document.querySelector('.workspace-files')`)).toBeNull()
    await page.evaluate(`document.querySelector('.focus-changes [data-action="open-review"]').click()`)
    expect(await page.evaluate(`document.querySelector('.focus-changes')?.dataset.activeSection`)).toBe("review")
  } finally {
    await page.close()
  }
}, 30_000)

test("returning from a task artifact restores the exact filtered row and releases the preview", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(375, 812)
    await page.setReducedMotion(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&transcriptProbe=1`)
    await waitFor(page, `typeof window.remoteSetSentMessages === 'function' && document.querySelector('[data-message-id="probe_tail"]') !== null`)
    await page.evaluate(`window.remoteSetSentMessages([{ id: 'probe_task_folder', type: 'assistant', agent: 'god', model: {providerID:'openai',id:'gpt-6'}, content:[{type:'text', text:'Review ~/.ycoding/data/tasks/ses_fixture/evidence-run4/ (312 items).'}], time:{created:3,completed:4} }]).then(() => true)`)
    await waitFor(page, `document.querySelector('[data-message-id="probe_task_folder"] [data-file-ref]') !== null`)
    await page.evaluate(`document.querySelector('[data-message-id="probe_task_folder"] [data-file-ref]').click()`)
    await waitFor(page, `document.querySelector('.artifact-preview iframe') !== null`)
    await page.evaluate(`document.querySelector('[aria-label="Back to folder"]').click()`)
    await waitFor(page, `document.querySelector('.artifact-preview__search input') !== null`)
    await page.evaluate(`(() => { const input = document.querySelector('.artifact-preview__search input'); input.value = 'shot-256'; input.dispatchEvent(new Event('input', { bubbles: true })) })()`)
    await waitFor(page, `document.querySelector('[data-artifact-entry="screenshots/shot-256.png"]') !== null`)
    await page.evaluate(`document.querySelector('[data-artifact-entry="screenshots/shot-256.png"]').click()`)
    await waitFor(page, `document.querySelector('.artifact-preview__image img')?.naturalWidth === 1`)
    await page.pressKey("Escape", "Escape", 27)
    await waitFor(page, `document.querySelector('[data-artifact-entry="screenshots/shot-256.png"]') !== null`)
    expect(await page.evaluate(`document.activeElement?.getAttribute('data-artifact-entry')`)).toBe("screenshots/shot-256.png")
    expect(await page.evaluate(`document.querySelector('.artifact-preview__search input').value`)).toBe("shot-256")
    expect(await page.evaluate(`document.querySelector('.artifact-preview__image')`)).toBeNull()
    expect(await page.evaluate(`window.requestLog.filter(r => r.operation === 'session.file.open').length`)).toBe(0)
  } finally {
    await page.close()
  }
}, 30_000)

test("refreshing captured changes does not issue another root listing or open a file on the device", async () => {
  const page = await browser!.openPage()
  try {
    await openChanges(page)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 96 }))`)
    await waitFor(page, `document.querySelector('.workspace-files [title="docs"]') !== null`)
    const reads = `window.requestLog.filter(item => item.operation === 'fs.browse' && item.input?.directory === '/workspace/ycoding').length`
    expect(await page.evaluate(reads)).toBe(1)
    await page.evaluate(`location.hash = '#screen/21'`)
    await waitFor(page, `document.querySelector('.focus-changes .focus-heading button') !== null`)
    await page.evaluate(`document.querySelector('.focus-changes .focus-heading button').click()`)
    await waitFor(page, `document.querySelector('.focus-changes .focus-heading button').disabled === false`)
    expect(await page.evaluate(reads)).toBe(1)
    expect(await page.evaluate(`window.requestLog.some(item => item.operation === 'session.file.open')`)).toBe(false)
  } finally {
    await page.close()
  }
}, 30_000)
