import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 120; i++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

const until = async (page: Page, expression: string, label: string, attempts = 320) => {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const openHoldSession = async () => {
  const page = await browser.openPage()
  await page.setViewport(1440, 900)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded&promptOutcome=hold#screen/134`)
  await until(
    page,
    `document.querySelector('[data-component-state="134"]') !== null && document.querySelector('.composer-resident textarea.composer__input:not(:disabled)') !== null`,
    "screen 134 and composer ready",
  )
  return page
}

const decodeRects = (value: unknown) => decodeArray((item) => {
  const row = decodeRecord(item)
  return {
    label: decodeString(row.label),
    x: decodeNumber(row.x),
    y: decodeNumber(row.y),
  }
})(value)

const decodePromptMutations = (value: unknown) => decodeArray((item) => {
  const row = decodeRecord(item)
  const input = decodeRecord(row.input)
  return {
    operation: decodeString(row.operation),
    id: decodeString(input.id),
  }
})(value)

const readActionRects = (page: Page) => page.evaluate(
  `[...document.querySelectorAll('[data-component-state="134"] .component-state__row button')].filter((button) => !button.closest('.component-state__examples')).map((button) => {
    const rect = button.getBoundingClientRect()
    return { label: button.textContent?.trim() ?? '', x: rect.x, y: rect.y }
  })`,
  decodeRects,
)

const readPromptMutations = (page: Page) => page.evaluate(
  `window.remoteMutationReport().filter((item) => item.operation === 'session.prompt')`,
  decodePromptMutations,
)

const sendPrompt = async (page: Page, text: string) => {
  await page.evaluate(`(() => {
    const input = document.querySelector('.composer-resident textarea.composer__input')
    input.focus()
    input.value = ${JSON.stringify(text)}
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })()`)
  await until(page, `document.querySelector('.composer-resident button.mini-composer__send:not(:disabled)') !== null`, "send button enabled")
  await page.evaluate(`document.querySelector('.composer-resident button.mini-composer__send').click()`)
}

test("#134 reflects failed prompt delivery, retries once without duplicate effects, and keeps primary controls stable", async () => {
  const page = await openHoldSession()
  try {
    await until(page, `document.querySelector('[data-component-state="134"] .component-state__slot[data-slot="ready"][aria-current="true"]') !== null`, "ready slot active")
    await until(page, `document.fonts.status === 'loaded'`, "web fonts loaded")
    const beforeRects = await readActionRects(page)
    expect(beforeRects.map((row) => row.label)).toEqual([
      "Focus composer",
      "Expand composer",
      "Attach file",
      "Voice conversation",
    ])

    await sendPrompt(page, "Retry through 134")
    await until(page, `window.remoteMutationReport().filter((item) => item.operation === 'session.prompt').length === 1`, "initial prompt dispatched")
    const initial = await readPromptMutations(page)
    const promptID = initial[0]!.id

    await page.evaluate(`window.remoteReleasePrompt('failed')`)
    await until(
      page,
      `document.querySelector('[data-component-state="134"] .component-state__slot[data-slot="failed"][aria-current="true"]') !== null && document.querySelector('[data-component-state="134"] button[data-action="retry-held-send"]') !== null`,
      "failed slot and retry control shown",
    )
    const failedFeedback = await page.evaluate(
      `document.querySelector('[data-component-state="134"] .component-state__feedback')?.textContent?.trim() ?? ''`,
      decodeString,
    )
    expect(failedFeedback).toContain("Synthetic failed prompt")

    expect(await readPromptMutations(page)).toEqual([{ operation: "session.prompt", id: promptID }])
    expect(await page.evaluate(`document.activeElement === document.querySelector('.composer-resident textarea.composer__input')`)).toBe(true)
    const failedRects = await readActionRects(page)
    expect(failedRects.map((row) => row.label)).toEqual(beforeRects.map((row) => row.label))
    for (let i = 0; i < beforeRects.length; i++) {
      expect(Math.abs(failedRects[i]!.x - beforeRects[i]!.x)).toBeLessThanOrEqual(1)
      expect(Math.abs(failedRects[i]!.y - beforeRects[i]!.y)).toBeLessThanOrEqual(1)
    }

    await page.evaluate(`window.scriptReply('The retry was admitted once'); document.querySelector('[data-component-state="134"] button[data-action="retry-held-send"]').click()`)
    await until(page, `window.remoteMutationReport().filter((item) => item.operation === 'session.prompt').length === 2`, "retry prompt dispatched")
    const afterRetry = await readPromptMutations(page)
    expect(afterRetry).toEqual([
      { operation: "session.prompt", id: promptID },
      { operation: "session.prompt", id: promptID },
    ])

    await page.evaluate(`window.remoteReleasePrompt('ok')`)
    await until(
      page,
      `document.querySelector('[data-component-state="134"] .component-state__slot[data-slot="ready"][aria-current="true"]') !== null && document.querySelector('[data-component-state="134"] button[data-action="retry-held-send"]') === null`,
      "ready slot restored after retry",
    )
    expect((await readPromptMutations(page)).length).toBe(2)

    await until(page, `window.providerAuthState().view?.messages.some(message => message.id === 'msg_reply_' + ${JSON.stringify(promptID)})`, "retry acknowledgement in the Session history")
    expect(await page.evaluate(`window.providerAuthState().view.messages.filter(message => message.kind === 'user' && message.text === 'Retry through 134').map(message => message.id)`)).toEqual([promptID])
    expect(await readPromptMutations(page)).toEqual(afterRetry)
    const settledRects = await readActionRects(page)
    for (let i = 0; i < beforeRects.length; i++) {
      expect(Math.abs(settledRects[i]!.x - beforeRects[i]!.x)).toBeLessThanOrEqual(1)
      expect(Math.abs(settledRects[i]!.y - beforeRects[i]!.y)).toBeLessThanOrEqual(1)
    }
  } finally {
    await page.close()
  }
}, 45_000)

test("#134 excludes a held-send failure belonging to another Session", async () => {
  const page = await openHoldSession()
  try {
    const initialSessionID = await page.evaluate(`new URLSearchParams(location.search).get('session_id')`, decodeString)
    expect(initialSessionID.length).toBeGreaterThan(0)
    expect(initialSessionID).toBe("ses_fixture")

    await sendPrompt(page, "Fail in first session")
    await until(page, `window.remoteMutationReport().filter((item) => item.operation === 'session.prompt').length === 1`, "first session prompt dispatched")
    await page.evaluate(`window.remoteReleasePrompt('failed')`)
    await until(
      page,
      `document.querySelector('[data-component-state="134"] .component-state__slot[data-slot="failed"][aria-current="true"]') !== null`,
      "failed slot active in first session",
    )

    const targetSessionID = "ses_running"
    expect(targetSessionID).not.toBe(initialSessionID)
    const rowSelector = `button.session-row[data-session-id="${targetSessionID}"]:not(:disabled)`
    const rowAlreadyMounted = await page.evaluate(`document.querySelector(${JSON.stringify(rowSelector)}) !== null`, decodeBoolean)
    if (!rowAlreadyMounted) {
      await page.evaluate(`location.hash = '#screen/133'`)
      await until(page, `document.querySelector('[data-component-state="133"]') !== null`, "screen 133 mounted")
      await page.evaluate(`document.querySelector('[data-component-state="133"] details.component-state__more').open = true`)
      await page.evaluate(`[...document.querySelectorAll('[data-component-state="133"] button')].find((button) => button.textContent?.trim() === 'Sessions sheet').click()`)
    }
    await until(page, `document.querySelector(${JSON.stringify(rowSelector)}) !== null`, "distinct actionable session row visible")
    await page.evaluate(`document.querySelector(${JSON.stringify(rowSelector)}).click()`)

    await until(
      page,
      `new URLSearchParams(location.search).get('session_id') === ${JSON.stringify(targetSessionID)}`,
      "active session switched to ses_running",
    )
    await page.evaluate(`location.hash = '#screen/134'`)
    await until(
      page,
      `document.querySelector('[data-component-state="134"]') !== null && document.querySelector('.composer-resident textarea.composer__input:not(:disabled)') !== null`,
      "screen 134 and composer ready on ses_running",
    )

    const activeSlot = await page.evaluate(
      `document.querySelector('[data-component-state="134"] .component-state__slot[aria-current="true"]')?.getAttribute('data-slot') ?? ''`,
      decodeString,
    )
    expect(["ready", "steering"]).toContain(activeSlot)
    const leakedFailure = await page.evaluate(
      `document.querySelector('[data-component-state="134"] .component-state__slot[data-slot="failed"][aria-current="true"]') !== null || document.querySelector('[data-component-state="134"] button[data-action="retry-held-send"]') !== null || document.querySelector('[data-component-state="134"] button[data-action="dismiss-held-send"]') !== null`,
      decodeBoolean,
    )
    expect(leakedFailure).toBe(false)
    expect((await readPromptMutations(page)).length).toBe(1)
  } finally {
    await page.close()
  }
}, 45_000)
