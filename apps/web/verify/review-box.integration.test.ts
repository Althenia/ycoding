import { afterAll, beforeAll, expect, test } from "bun:test"
import { mkdtemp, rm } from "node:fs/promises"
import { join } from "node:path"
import { tmpdir } from "node:os"
import { launchBrowser, decodeArray, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4533
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
let captures: string
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 60 && !(await ready()); index++) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 1440, 900)
  captures = await mkdtemp(join(tmpdir(), "ycoding-review-box-"))
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited; if (captures) await rm(captures, { recursive: true }) }, 30_000)

const box = ".review-box"
const item = (id: string) => `${box} [data-review-item="${id}"]`
const buttons = (page: Page, id: string) => page.evaluate(`[...document.querySelectorAll('${item(id)} .request__actions button')].map(button => button.textContent.trim())`, decodeArray(decodeString))
const decisions = (page: Page) => page.evaluate(`window.remoteMutationReport().filter(entry => entry.operation === 'session.review.decide').map(entry => entry.input)`, decodeArray((value: unknown) => value))
const click = (page: Page, selector: string, label: string) => page.evaluate(`(() => { const id = ${JSON.stringify(selector)}.match(/data-review-item="([^"]+)"/)?.[1]; if (id) document.querySelector('[data-review-row="' + id + '"]')?.click(); [...document.querySelectorAll(${JSON.stringify(selector)})].find(button => button.textContent.trim() === ${JSON.stringify(label)})?.click() })()`)
async function openReview(page: Page) {
  await wait(page, `document.querySelector('[aria-label="Open Review"]') !== null`)
  await page.evaluate(`document.querySelector('[aria-label="Open Review"]').click()`)
  await wait(page, `document.querySelector('[data-tab="review"][aria-selected="true"]') !== null`)
}

test("pending reviews dock immediately in the conversation and remain available in the Team Review tab", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1`)
    await wait(page, `(window.remoteOperationReport?.().operations['session.review.list'] ?? 0) >= 1`)
    expect(await page.evaluate(`document.querySelectorAll('#pending-requests [data-review-item]').length`)).toBe(1)
    await page.evaluate(`document.querySelector('[aria-label="Open Review"]').click()`)
    await wait(page, `document.querySelector('[role="tab"][data-tab="review"][aria-selected="true"]') !== null`)
    expect(await page.evaluate(`document.querySelectorAll('[data-review-row]').length`)).toBe(5)
    await page.evaluate(`document.querySelector('[data-review-row="rvw_child"]').click()`)
    await wait(page, `document.querySelector('[data-review-item="rvw_child"] textarea')?.getBoundingClientRect().height > 0`)
    expect(await page.evaluate(`document.activeElement?.classList.contains('review-box__back')`)).toBe(true)
    expect(await page.evaluate(`[...document.querySelectorAll('#session-companion-panel [data-review-item]')].filter(item => item.getBoundingClientRect().height > 0).length`)).toBe(1)
    await page.evaluate(`(() => { const field = document.querySelector('[data-review-item="rvw_child"] textarea'); field.value = 'Draft'; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
    await page.evaluate(`document.querySelector('.review-box__back').click()`)
    await wait(page, `document.activeElement?.getAttribute('data-review-row') === 'rvw_child'`)
    await page.evaluate(`document.querySelector('[data-review-row="rvw_child"]').click()`)
    expect(await page.evaluate(`document.querySelector('[data-review-item="rvw_child"] textarea').value`)).toBe('Draft')
    const reads = await page.evaluate(`window.remoteOperationReport().operations['session.review.list']`)
    await page.evaluate(`window.remoteInvalidateSessions()`)
    await wait(page, `(window.remoteOperationReport().operations['session.review.list'] ?? 0) > ${reads}`)
    expect(await page.evaluate(`document.querySelector('[data-review-item="rvw_child"] textarea').value`)).toBe('Draft')
    await page.evaluate(`document.querySelector('.review-box__back').click(); document.querySelector('[data-review-row="rvw_delete"]').click()`)
    await click(page, `${item("rvw_delete")} button`, "Deny")
    await wait(page, `document.querySelector('[data-review-row="rvw_delete"]') === null`)
    await wait(page, `document.activeElement?.hasAttribute('data-review-row')`)
    expect(await page.evaluate(`document.querySelectorAll('[data-review-row]').length`)).toBe(4)
  } finally { await page.close() }
}, 30_000)

test("switching the owning Session cannot carry a Review draft into another Session", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(390, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1`)
    await openReview(page)
    await page.evaluate(`document.querySelector('[data-review-row="rvw_child"]').click()`)
    await page.evaluate(`(() => { const field = document.querySelector('[data-review-item="rvw_child"] textarea'); field.value = 'Private draft'; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
    await click(page, `${item("rvw_child")} .request__fields button`, "child · general · Prepare the release")
    await wait(page, `location.search.includes('ses_child')`)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-review-item="rvw_child"] textarea')].filter((field) => field.getClientRects().length > 0).map((field) => field.value)`, decodeArray(decodeString))).not.toContain("Private draft")
    await openReview(page)
    await wait(page, `document.querySelector('[data-review-row="rvw_child"]') !== null`)
    await page.evaluate(`document.querySelector('[data-review-row="rvw_child"]').click()`)
    expect(await page.evaluate(`document.querySelector('[data-review-item="rvw_child"] textarea').value`)).toBe("")
    expect(await decisions(page)).toEqual([])
  } finally { await page.close() }
}, 30_000)

test("switching devices removes the old Review controls without sending a decision", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&machines=distinct`)
    await openReview(page)
    await page.evaluate(`document.querySelector('[data-review-row="rvw_delete"]').click()`)
    await page.evaluate(`window.dotsFixture.connect('dev_laptop')`)
    await wait(page, `(() => { const card = document.querySelector('[data-review-item="rvw_delete"]'); return card === null || card.getClientRects().length === 0 })()`)
    expect(await decisions(page)).toEqual([])
  } finally { await page.close() }
}, 30_000)

for (const width of [1440, 390]) for (const theme of ["light", "dark"]) {
  test(`the review box lists deferred requests and sends human decisions at ${width} in ${theme}`, async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await openReview(page)
      await wait(page, `document.querySelectorAll('${box} [data-review-item]').length === 5`)
      expect(await page.evaluate(`document.querySelector('${box} .review-box__title')?.textContent`)).toBe("Review · 5 waiting")
      expect(await page.evaluate(`document.querySelectorAll('#pending-requests [data-review-item]').length`)).toBe(1)
      await wait(page, `document.querySelector('#session-companion-panel .session-status__mode[data-mode="review"]') !== null`)
      expect(await page.evaluate(`document.querySelector('#session-companion-panel .session-status__mode[data-mode="review"]')?.getAttribute('data-tooltip') ?? null`)).toBe("review 5")
      if (width >= 768) {
        await page.evaluate(`document.querySelector('[aria-label="Close Session companion"]').click()`)
        await wait(page, `document.querySelector('.app--team-open') === null`)
        await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
        await wait(page, `document.querySelector('.overlay--sessions-sheet .session-row--active') !== null`)
        expect(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .session-row--active .chip')].filter(chip => { const r=chip.getBoundingClientRect(), p=chip.closest('.session-row').getBoundingClientRect(); return r.width>0 && r.height>0 && r.left>=p.left && r.right<=p.right && r.top>=p.top && r.bottom<=p.bottom }).map(chip => chip.textContent)`)).toContain("review 5")
        await page.pressEscape()
        await wait(page, `document.querySelector('.overlay--sessions-sheet') === null`)
        await openReview(page)
      }
      expect(await buttons(page, "rvw_delete")).toEqual(["Deny", "Allow once", "Allow for this Session"])
      expect(await page.evaluate(`document.querySelector('${item("rvw_delete")}').classList.contains('request--hard') || document.querySelector('${item("rvw_delete")}').textContent.includes('Hard review')`)).toBe(false)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('${item("rvw_delete")}')).borderTopColor`)).toBe(await page.evaluate(`getComputedStyle(document.querySelector('${item("rvw_permission")}')).borderTopColor`))
      expect(await buttons(page, "rvw_hosts")).toEqual(["Deny", "Allow once", "Allow for this Session"])
      expect(await buttons(page, "rvw_permission")).toEqual(["Deny", "Allow once", "Allow for this Session"])
      expect(await buttons(page, "rvw_question")).toEqual(["Submit", "Dismiss"])
      expect(await buttons(page, "rvw_child")).toEqual(["Submit", "Dismiss"])
      const child = await page.evaluate(`document.querySelector('${item("rvw_child")}').textContent`)
      expect(child).toContain("child · general · Prepare the release")
      expect(child).toContain("The decision model was not confident · model choice main · confidence 0.4237")
      expect(await page.evaluate(`document.querySelector('${item("rvw_delete")}').textContent`)).toContain("rm -rf <build>")
      await page.evaluate(`document.querySelector('[data-review-row="rvw_delete"]').click()`)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll('${item("rvw_delete")} button')].every(button => button.getBoundingClientRect().right <= innerWidth)`)).toBe(true)
      if (width === 390) expect(await page.evaluate(`[...document.querySelectorAll('${item("rvw_delete")} .request__actions button')].every(button => button.getBoundingClientRect().height >= 43.5)`)).toBe(true)
      await page.screenshot().then((image) => Bun.write(join(captures, `review-box-${width}-${theme}.png`), Buffer.from(image, "base64")))

      await click(page, `${item("rvw_delete")} button`, "Deny")
      await wait(page, `document.querySelector('${item("rvw_delete")}') === null`)
      await page.evaluate(`document.querySelector('${item("rvw_question")} input[type="radio"]')?.click()`)
      await click(page, `${item("rvw_question")} button`, "Submit")
      await wait(page, `document.querySelector('${item("rvw_question")}') === null`)
      await page.evaluate(`(() => { const field = document.querySelector('${item("rvw_child")} textarea'); field.value = 'Use Fixed'; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
      await click(page, `${item("rvw_child")} button`, "Submit")
      await wait(page, `document.querySelector('${item("rvw_child")}') === null`)
      await click(page, `${item("rvw_hosts")} button`, "Allow for this Session")
      await wait(page, `document.querySelector('${item("rvw_hosts")}') === null`)
      expect(await page.evaluate(`document.querySelector('${box} .review-box__title')?.textContent`)).toBe("Review · 1 waiting")
      await click(page, `${item("rvw_permission")} button`, "Allow once")
      await wait(page, `document.querySelectorAll('${box} [data-review-item]').length === 0`)
      expect(await decisions(page)).toEqual([
        { itemID: "rvw_delete", decision: { kind: "guardrail", reply: "reject" } },
        { itemID: "rvw_question", decision: { kind: "question", answers: { q0: "main" } } },
        { itemID: "rvw_child", decision: { kind: "subagent_question", text: "Use Fixed" } },
        { itemID: "rvw_hosts", decision: { kind: "guardrail", reply: "always" } },
        { itemID: "rvw_permission", decision: { kind: "permission", reply: "once" } },
      ])
      expect(await page.evaluate(`window.remoteMutationReport().every(entry => entry.operation !== 'session.prompt' && entry.operation !== 'session.autonomy.set')`)).toBe(true)
      expect(await page.evaluate(`document.querySelector('#session-companion-panel .session-status__mode[data-mode="review"]') === null`)).toBe(true)
      expect(await page.evaluate(`[...document.querySelectorAll('.session-row--active .chip')].map(chip => chip.textContent)`)).not.toContain("review 1")
    } finally { await page.close() }
  }, 120_000)
}

test("an uncertain decision stays visible with its item and is never sent again on its own", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&reviewDecide=unknown`)
    await openReview(page)
    await wait(page, `document.querySelector('${item("rvw_permission")}') !== null`)
    await click(page, `${item("rvw_permission")} button`, "Deny")
    await wait(page, `document.querySelector('${item("rvw_permission")} [role="alert"]')?.textContent?.includes('Outcome unknown') === true`)
    await Bun.sleep(300)
    expect(await decisions(page)).toEqual([{ itemID: "rvw_permission", decision: { kind: "permission", reply: "reject" } }])
    expect(await page.evaluate(`[...document.querySelectorAll('${item("rvw_permission")} .request__actions button')].every(button => !button.disabled)`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("deferred requests with automatic decisions disabled show their reason without implying a model decided", async () => {
  for (const width of [1440, 390]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=disabled`)
      await openReview(page)
      await wait(page, `document.querySelectorAll('${box} [data-review-item]').length === 3`)
      for (const id of ["rvw_off_question", "rvw_off_child", "rvw_off_guardrail"]) {
        const note = await page.evaluate(`document.querySelector('${item(id)}').textContent.replace(/\\s+/g, ' ')`)
        expect(note, id).toContain("Automatic decisions are disabled")
        expect(note, id).not.toMatch(/decision model|model choice|confidence|escalated/i)
      }
      expect(await buttons(page, "rvw_off_guardrail")).toEqual(["Deny", "Allow once", "Allow for this Session"])
      expect(await page.evaluate(`document.querySelector('${item("rvw_off_question")} .field, ${item("rvw_off_question")} input, ${item("rvw_off_question")} textarea') !== null && document.querySelector('${item("rvw_off_child")} textarea') !== null`)).toBe(true)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
    } finally { await page.close() }
  }
}, 60_000)

test("the attribution jumps to the Session that owns the item", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1`)
    await openReview(page)
    await wait(page, `document.querySelector('${item("rvw_child")}') !== null`)
    await click(page, `${item("rvw_child")} .request__fields button`, "child · general · Prepare the release")
    await wait(page, `location.search.includes('ses_child')`)
  } finally { await page.close() }
}, 30_000)

test("a failed review list stays in Team Review and Retry loads the open items", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&reviewList=error`)
    await wait(page, `(window.remoteOperationReport?.().operations['session.review.list'] ?? 0) >= 1 && document.querySelector('[aria-label="Open Team"]:not([disabled])') !== null`)
    await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
    await wait(page, `document.querySelector('[role="tab"][data-tab="review"]') !== null`)
    await page.evaluate(`document.querySelector('[role="tab"][data-tab="review"]').click()`)
    await wait(page, `document.querySelector('${box} [role="alert"]')?.textContent?.includes('could not be loaded') === true`)
    expect(await page.evaluate(`document.querySelector('.top-bar [aria-label="Open Review"]') === null && !document.querySelector('.top-bar').innerText.includes('Review unavailable')`)).toBe(true)
    expect(await decisions(page)).toEqual([])
    await click(page, `${box} button`, "Retry")
    await wait(page, `document.querySelectorAll('${box} [data-review-item]').length === 5`)
    expect(await page.evaluate(`document.querySelector('${box} > [role="alert"]') === null`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("a failed Review refresh keeps resident items and the draft through Retry", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1`)
    await openReview(page)
    await page.evaluate(`document.querySelector('[data-review-row="rvw_child"]').click()`)
    await page.evaluate(`(() => { const field = document.querySelector('[data-review-item="rvw_child"] textarea'); field.value = 'Saved draft'; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
    await page.evaluate(`window.remoteFailNextReview(); window.remoteInvalidateSessions()`)
    await wait(page, `document.querySelector('${box} [role="alert"]')?.textContent?.includes('could not be loaded') === true`)
    expect(await page.evaluate(`document.querySelectorAll('[data-review-row]').length`)).toBe(5)
    expect(await page.evaluate(`document.querySelector('[data-review-item="rvw_child"] textarea').value`)).toBe("Saved draft")
    await click(page, `${box} button`, "Retry")
    await wait(page, `document.querySelector('${box} > [role="alert"]') === null`)
    expect(await page.evaluate(`document.querySelector('[data-review-item="rvw_child"] textarea').value`)).toBe("Saved draft")
    expect(await decisions(page)).toEqual([])
  } finally { await page.close() }
}, 30_000)

test("a failed decision keeps the form input and the item visible without automatic replay", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&reviewDecide=failed`)
    await openReview(page)
    await wait(page, `document.querySelector('${item("rvw_child")} textarea') !== null`)
    await page.evaluate(`(() => { const field = document.querySelector('${item("rvw_child")} textarea'); field.value = 'Keep this answer'; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
    await click(page, `${item("rvw_child")} button`, "Submit")
    await wait(page, `document.querySelector('${item("rvw_child")} [role="alert"]')?.textContent?.includes('Decision was not accepted') === true`)
    expect(await page.evaluate(`document.querySelector('${item("rvw_child")} textarea').value`)).toBe("Keep this answer")
    expect(await decisions(page)).toHaveLength(1)
  } finally { await page.close() }
}, 30_000)

async function openSettingsMore(page: Page, summary: string): Promise<void> {
  const details = `[...document.querySelectorAll('.route-panel--active details.preferences__more, .route-panel:not([inert]) details.preferences__more')].find(node => node.querySelector('summary')?.textContent?.trim() === ${JSON.stringify(summary)})`
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`${details} !== undefined`, Boolean); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`(() => { const node = ${details}; if (node && !node.open) node.querySelector('summary').click() })()`)
  for (let attempt = 0; attempt < 80 && !await page.evaluate(`(${details}?.open === true && ${details}.children.length > 1)`, Boolean); attempt += 1) await Bun.sleep(50)
}

async function openMachineSettings(page: Page) {
  await wait(page, `document.querySelector('.top-bar__switcher') !== null`)
  await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
  await wait(page, `document.querySelector('a[href*="/remote/settings"]') !== null`)
  await page.evaluate(`document.querySelector('a[href*="/remote/settings"]').click()`)
  await wait(page, `document.location.pathname.includes('/remote/settings')`)
  await page.evaluate(`(() => {
    const visible = (el) => el && el.getClientRects().length > 0;
    const machine = () => [...document.querySelectorAll('nav button, nav a, [role="tab"]')].find(el => el.textContent?.trim() === 'Machine & pairing');
    const all = () => [...document.querySelectorAll('button')].find(el => el.textContent?.trim() === 'All settings');
    if (!visible(machine()) && visible(all())) all().click();
  })()`)
  await wait(page, `[...document.querySelectorAll('nav button, nav a, [role="tab"]')].some(el => el.textContent?.trim() === 'Machine & pairing' && el.getClientRects().length > 0)`)
  await page.evaluate(`[...document.querySelectorAll('nav button, nav a, [role="tab"]')].find(el => el.textContent?.trim() === 'Machine & pairing').click()`)
  await openSettingsMore(page, "More")
}

test("keep-awake stays in Machine settings instead of the conversation header", async () => {
  for (const width of [1440, 390]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&keepAwake=on`)
      await wait(page, `document.querySelector('[aria-label="Open Team"]:not([disabled])') !== null`)
      expect(await page.evaluate(`!document.querySelector('.top-bar').innerText.includes('keep-awake') && document.querySelector('.keep-awake-indicator') === null`)).toBe(true)
      await openMachineSettings(page)
      await wait(page, `document.querySelector('input[aria-labelledby="machine-awake-label"]')?.checked === true`)
      await wait(page, `document.querySelector('.route-panel--active button[role="switch"][aria-label="Keep machine awake"]')?.getAttribute('aria-checked') === 'true'`)
    } finally { await page.close() }
  }
}, 120_000)

test("Machine settings reflect the palette's keep-awake change without reloading", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none`)
    await wait(page, `document.querySelector('.top-bar') !== null`)
    await page.evaluate(`window.keepAwakePageIdentity = document.querySelector('.app')`)
    await page.evaluate(`document.querySelector('button[aria-label="Open command palette"]')?.click()`)
    await wait(page, `document.querySelector('dialog[aria-label="Command palette"][open]') !== null`)
    await page.evaluate(`(() => { const input = document.querySelector('dialog[aria-label="Command palette"] input'); input.value = 'keep'; input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
    await wait(page, `document.getElementById('command-palette-option-machine.keepAwake') !== null`)
    await page.evaluate(`document.getElementById('command-palette-option-machine.keepAwake').click()`)
    await wait(page, `window.remoteMutationReport().some(entry => entry.operation === 'keepAwake.set')`)
    await openMachineSettings(page)
    await wait(page, `document.querySelector('input[aria-labelledby="machine-awake-label"]')?.checked === true`)
      await wait(page, `document.querySelector('.route-panel--active button[role="switch"][aria-label="Keep machine awake"]')?.getAttribute('aria-checked') === 'true'`)
    await page.evaluate(`document.querySelector('input[aria-labelledby="machine-awake-label"]').click()`)
    await wait(page, `window.remoteMutationReport().filter(entry => entry.operation === 'keepAwake.set').length === 2`)
    await page.evaluate(`history.back()`)
    await wait(page, `document.querySelector('.top-bar') !== null && document.querySelector('.keep-awake-indicator') === null`)
    expect(await page.evaluate(`window.keepAwakePageIdentity === document.querySelector('.app')`)).toBe(true)
    expect(await page.evaluate(`window.remoteMutationReport().filter(entry => entry.operation === 'keepAwake.set').length`)).toBe(2)
  } finally { await page.close() }
}, 30_000)

test("review controls disable throughout a pending decision and ignore a duplicate click", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&latency=500`)
    await openReview(page)
    await wait(page, `document.querySelector('${item("rvw_permission")}') !== null`)
    await click(page, `${item("rvw_permission")} button`, "Allow once")
    expect(await page.evaluate(`[...document.querySelectorAll('${item("rvw_permission")} .request__actions button')].every(button => button.disabled)`)).toBe(true)
    await click(page, `${item("rvw_permission")} button`, "Allow once")
    await wait(page, `document.querySelector('${item("rvw_permission")}') === null`)
    expect(await decisions(page)).toEqual([{ itemID: "rvw_permission", decision: { kind: "permission", reply: "once" } }])
  } finally { await page.close() }
}, 30_000)

test("an idle Session with family review items docks the oldest item immediately without a waiting status label", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1`)
    await wait(page, `document.querySelector('[aria-label="Open Review"]') !== null`)
    await page.evaluate(`window.responseSnapshot([], [], false)`)
    await wait(page, `document.querySelector('#pending-requests [data-review-item]') !== null`)
    expect(await page.evaluate(`document.querySelector('.workspace__main .session-status__label')`)).toBeNull()
  } finally { await page.close() }
}, 30_000)

async function wait(page: Page, expression: string) {
  for (let index = 0; index < 50; index++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(100)
  }
  throw new Error(`Timed out: ${expression}`)
}
async function scrollTranscript(page: Page, edge: "start" | "end") {
  await wait(page, `document.querySelectorAll('.workspace__scroll .transcript-navigation__item').length > 0`)
  const point = await page.evaluate(`(() => {
    const sc = document.querySelector('.workspace__scroll');
    const rect = sc.getBoundingClientRect();
    const x = rect.left + rect.width / 2;
    for (const frac of [0.25, 0.15, 0.35, 0.5, 0.1]) {
      const y = rect.top + rect.height * frac;
      if (sc.contains(document.elementFromPoint(x, y))) return { x, y };
    }
    return { x, y: rect.top + rect.height / 2 };
  })()`, (value) => { const record = decodeRecord(value); return { x: decodeNumber(record.x), y: decodeNumber(record.y) } })
  for (let pass = 0; pass < 5; pass++) {
    await page.wheel(point.x, point.y, 0, edge === "start" ? -10000 : 10000)
    await Bun.sleep(80)
    const settled = await page.evaluate(`(() => { const el = document.querySelector('.workspace__scroll'); if (!el) return false; return ${edge === "start" ? "el.scrollTop <= 1" : "el.scrollTop + el.clientHeight >= el.scrollHeight - 2"} })()`)
    if (settled) return
  }
}

test("permission display uses readable escaped names and current-Session patterns without changing reply identity", async () => {
  for (const mode of ["saved", "no-save", "human"]) for (const width of [1440, 390]) for (const theme of ["light", "dark"]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.setCoarsePointer(width === 390)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&permissionDisplay=${mode}`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await wait(page, `document.querySelector('#pending-requests .request--permission') !== null`)
      const live = "#pending-requests .request--permission"
      const liveText = await page.evaluate(`document.querySelector('${live}').textContent`, decodeString)
      const liveActions = await page.evaluate(`[...document.querySelectorAll('${live} .request__actions button')].map(button => button.textContent.trim())`, decodeArray(decodeString))
      expect(liveActions).toEqual(mode === "saved" ? ["Deny", "Allow once", "Allow for this Session"] : ["Deny", "Allow once"])
      if (mode !== "saved") expect(liveActions).not.toContain("Allow for this Session")
      expect(liveText).toContain("Permission · ChatGPT · Work Calendar\\u202e\\u000a · List Events")
      expect(liveText).toContain("connector-42")
      expect(liveText).not.toContain("012345abcdef")
      expect(liveText).not.toContain("\u202e")
      expect(liveText.includes("Allow for this Session")).toBe(mode === "saved")
      if (mode === "saved") expect(liveText).toContain("Alwaysconnector-42")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      await click(page, `${live} button`, mode === "saved" ? "Allow for this Session" : "Allow once")
      await wait(page, `window.remoteMutationReport().some(entry => entry.operation === 'session.permission.reply')`)
      expect(await page.evaluate(`window.remoteMutationReport().find(entry => entry.operation === 'session.permission.reply').input`)).toEqual({ requestID: "per_fixture", reply: mode === "saved" ? "always" : "once" })

      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&permissionDisplay=${mode}`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await openReview(page)
      await wait(page, `document.querySelector('${item("rvw_permission")}') !== null`)
      const deferredText = await page.evaluate(`document.querySelector('${item("rvw_permission")}').textContent`, decodeString)
      expect(deferredText).toContain("Permission · ChatGPT · List Events")
      expect(deferredText).toContain("connector-42")
      expect(deferredText).not.toContain("012345abcdef")
      expect(deferredText).not.toContain("\u202e")
      expect(deferredText.includes("Allow for this Session")).toBe(mode === "saved")
      if (mode === "saved") expect(deferredText).toContain("Alwaysconnector-42")
      await click(page, `${item("rvw_permission")} button`, mode === "saved" ? "Allow for this Session" : "Allow once")
      await wait(page, `document.querySelector('${item("rvw_permission")}') === null`)
      expect(await decisions(page)).toEqual([{ itemID: "rvw_permission", decision: { kind: "permission", reply: mode === "saved" ? "always" : "once" } }])
    } finally { await page.close() }
  }
}, 60_000)
async function ready() { return fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok, () => false) }

test("guardrail rows, review items, and decision tools show every grade with literal evidence in both themes and sizes", async () => {
  for (const width of [390, 1440]) for (const theme of ["light", "dark"]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.setCoarsePointer(width === 390)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&grades=1`)
      await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      await scrollTranscript(page, "start")
      await wait(page, `document.querySelectorAll('.guardrail-decisions [data-guardrail-request]').length === 2`)
      expect(await page.evaluate(`[...document.querySelectorAll('.guardrail-decisions details')].every(row => !row.open)`)).toBe(true)
      const row = '[data-guardrail-request="grq_graded"]'
      await page.evaluate(`document.querySelector('${row} details').open = true`)
      const labels = () => page.evaluate(`[...document.querySelectorAll('${row} .decision-grades__choice')].map(label => label.textContent)`, decodeArray(decodeString))
      expect(await labels()).toEqual(["Approve all", "Approve", "Reject", "Escalate"])
      expect(await page.evaluate(`document.querySelector('${row} [data-selected="true"]').textContent`)).toContain("0.934567")
      expect(await page.evaluate(`document.querySelector('${row} [data-selected="true"]').textContent`)).toContain("Selected")
      expect(await page.evaluate(`document.querySelector('${row} .decision-grades').textContent`)).toContain("<img src=x onerror=alert(1)>")
      expect(await page.evaluate(`document.querySelectorAll('.decision-grades img, .decision-grades script').length`)).toBe(0)
      await page.evaluate(`document.querySelector('[data-guardrail-request="grq_legacy"] details').open = true`)
      expect(await page.evaluate(`document.querySelector('[data-guardrail-request="grq_legacy"]').textContent`)).toContain("model choice reject · confidence 0.71")
      await scrollTranscript(page, "end")
      await openReview(page)
      await page.evaluate(`document.querySelector('[data-review-row="rvw_delete"]').click()`)
      await wait(page, `document.querySelector('${item("rvw_delete")}') !== null && [...document.querySelectorAll('.transcript-tool__name')].some(name => name.textContent.toLowerCase().includes('decision'))`)
      expect(await page.evaluate(`document.querySelector('${item("rvw_delete")} .decision-grades [data-selected="true"]').textContent`)).toContain("Escalate")
      expect(await page.evaluate(`document.querySelectorAll('${item("rvw_delete")} .decision-grades li').length`)).toBe(4)
      await page.evaluate(`(() => { const block = [...document.querySelectorAll('.transcript-tool')].find(block => block.querySelector('.transcript-tool__name').textContent.toLowerCase().includes('decision')); window.gradedTool = block; block.querySelector('button').click() })()`)
      await wait(page, `window.gradedTool.querySelectorAll('.decision-grades li').length === 4`)
      expect(await page.evaluate(`window.gradedTool.querySelectorAll('[data-selected="true"]').length`)).toBe(0)
      expect(await page.evaluate(`window.gradedTool.textContent`)).toContain("The helper completed its judgments.")
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth && [...document.querySelectorAll('.decision-grades')].every(element => element.scrollWidth <= element.clientWidth)`)).toBe(true)
      expect(await decisions(page)).toEqual([])
      await page.evaluate(`document.querySelector(${JSON.stringify(width < 768 ? ".companion__back" : '[aria-label="Close Session companion"]')}).click()`)
      await wait(page, `document.querySelector('.app--team-open') === null`)
      await page.evaluate(`Promise.all(document.getAnimations().filter(animation => animation.effect?.getTiming().iterations !== Infinity).map(animation => animation.finished.catch(() => {})))`)
      await scrollTranscript(page, "start")
      await wait(page, `document.querySelector('${row}') !== null`)
      await page.evaluate(`document.querySelector('${row}').scrollIntoView({ block: 'start' })`)
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
      await Bun.write(join(captures, `guardrail-grades-${width}-${theme}.png`), Buffer.from(await page.screenshot(), "base64"))
    } finally { await page.close() }
  }
}, 120_000)

test("Review jumps select only the matching kind, keyboard shortcuts ignore held keys and dispatch once", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(375, 812)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&goal=none&review=1&grades=1`)
    await openReview(page)
    await wait(page, `document.querySelectorAll('[data-review-row]').length === 5`)
    const jump = (number: number) => page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', {detail:${number}}))`)
    const selected = () => page.evaluate(`document.querySelector('.review-box [data-review-row][aria-pressed=true]')?.dataset.reviewRow ?? null`)
    const requestPage = (number: number) => `[data-request-screen="${number}"]`
    const onPage = (number: number, id: string) => `${requestPage(number)} [data-review-item="${id}"]`
    const inView = (selector: string) => `(() => {const element = document.querySelector('${selector}'); if (!element) return false; const r = element.getBoundingClientRect(); return r.height > 0 && r.top < innerHeight && r.bottom > 0})()`
    const rendered = (selector: string) => `document.querySelector('${selector}')?.getBoundingClientRect().height > 0`
    const listed = (number: number) => page.evaluate(`[...document.querySelectorAll('${requestPage(number)} [data-review-item]')].map((card) => card.dataset.reviewItem)`, decodeArray(decodeString))
    await jump(89)
    await wait(page, `document.querySelector('${onPage(89, "rvw_question")}')?.getBoundingClientRect().height > 0`)
    expect(await listed(89)).toEqual(["rvw_question", "rvw_child"])
    await jump(90)
    await wait(page, `document.querySelector('${requestPage(90)}')?.innerText.includes('No structured request is waiting.')`)
    expect(await listed(90)).toEqual([])
    await jump(91)
    await wait(page, rendered(onPage(91, "rvw_delete")))
    expect(await listed(91)).toEqual(["rvw_delete", "rvw_hosts"])
    await jump(94)
    await wait(page, `Boolean(document.querySelector('[data-suite-surface="decision-history"] [data-guardrail-request="grq_graded"] time')?.dateTime)`)
    expect(await page.evaluate(`document.querySelector('section.preferences[aria-label="Decisions & recovery"]')?.innerText`)).toContain("Decision history")
    expect(await page.evaluate(`document.querySelector('[data-suite-surface="decision-history"] [data-guardrail-request="grq_graded"] time')?.dateTime`)).toBeTruthy()
    await jump(88)
    expect(await page.evaluate(`document.querySelector('[data-review-row=rvw_permission]').innerText`)).toContain("Waiting")
    await page.evaluate(`document.querySelector('[data-review-row=rvw_question]').focus()`)
    await page.pressKey("End", "End", 35)
    expect(await page.evaluate(`document.activeElement.dataset.reviewRow`)).toBe("rvw_permission")
    await page.pressKey("Enter", "Enter", 13)
    expect(await selected()).toBe("rvw_permission")
    await page.pressKey("Escape", "Escape", 27)
    expect(await page.evaluate(`document.activeElement.dataset.reviewRow`)).toBe("rvw_permission")
    await jump(92)
    await wait(page, rendered(onPage(92, "rvw_permission")))
    expect(await listed(92)).toEqual(["rvw_permission"])
    await page.evaluate(`(() => { const button = document.querySelector('${onPage(92, "rvw_permission")} [data-decision-key=y]'); button.focus(); button.dispatchEvent(new KeyboardEvent('keydown',{key:'n',repeat:true,bubbles:true})) })()`)
    await page.pressKey("n", "KeyN", 78, undefined, 8)
    expect(await page.evaluate(`document.activeElement.dataset.decisionKey`)).toBe("y")
    expect(await decisions(page)).toEqual([])
    await page.pressKey("n", "KeyN", 78)
    await wait(page, `!document.querySelector('${onPage(92, "rvw_permission")}')`)
    expect(await decisions(page)).toEqual([{ itemID: "rvw_permission", decision: { kind: "permission", reply: "reject" } }])
    expect(await page.evaluate(`document.documentElement.scrollWidth - innerWidth`)).toBe(0)
  } finally { await page.close() }
}, 30_000)
