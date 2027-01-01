import { afterAll, beforeAll, expect, test } from "bun:test"
import { readFile, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { caseLimit, decodeArray, decodeNumber, decodeRecord, decodeString, settled, until, type Page } from "./cdp"
import { current, editor, element, idle, input, named, point, ready, tap } from "./phone-connected-actions"
import { blankTargets, observePhone, type PhoneObserver } from "./phone-connected-observer"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"

let run: PhoneRuntime
const model = { providerID: "offline", id: "local" }
const id = () => `msg_${crypto.randomUUID().replaceAll("-", "")}`
const row = (key: string) => `.phone-transcript [data-source-message="${key}"]`
const actions = 'dialog[open][aria-label="Message actions"]'
const confirmation = `${actions} .pd-confirm`
const reactions = '[role="group"][aria-label="Reply reactions"]'
const draft = "Keep this draft"
const snapshot = async (session: string) => decodeRecord(await run.api("session.snapshot", session))
const messages = async (session: string) => decodeArray(decodeRecord)((await snapshot(session)).messages)
const writes = (observer: PhoneObserver) => observer.trace.filter(entry => entry.event === "request" &&
  /^session\.(deleteMessage|message\.rate|regenerate|prompt|revert\..+|pending\.(remove|steer|edit)|interrupt|remove)$/.test(String(entry.operation)))
  .map(entry => [entry.operation, entry.sessionID])

beforeAll(async () => {
  run = await startPhoneRuntime()
  await writeFile(join(run.env.XDG_CONFIG_HOME, "ycoding", "ycoding.json"), JSON.stringify({
    model: "offline/local", efficiency: { title: "off" },
    providers: { offline: {
      name: "Disconnected loopback", package: "@ai-sdk/openai-compatible", settings: { baseURL: "http://127.0.0.1:0/v1" },
      models: { local: { name: "Offline", api: "chat", limit: { context: 200000, output: 8000 } } },
    } },
  }), { flag: "wx", mode: 0o600 })
  await run.restart()
  const page = await run.open()
  try {
    await ready(page, run.url())
    await run.verifyTelemetryOff(page)
  } finally { await page.close() }
}, 360_000)

afterAll(async () => { await run?.close() }, 180_000)

async function conversation(title: string) {
  const value = decodeRecord(await run.api("session.create", undefined, { title, location: { directory: run.cwd }, model }))
  expect(value).toMatchObject({ title, model, location: { directory: run.cwd } })
  return decodeString(value.id)
}

async function interrupt(session: string, prompt: string, beforeStop?: (reply: string) => Promise<void>) {
  const current = async () => {
    const rows = await messages(session)
    const index = rows.findIndex(item => item.id === prompt && item.type === "user")
    return index < 0 ? undefined : rows.slice(index + 1).find(item => item.type === "assistant")
  }
  await settled(async () => !!(await current())?.retry, () => "No Step reached retry on the disconnected loopback route")
  const reply = decodeString((await current())?.id)
  try { await beforeStop?.(reply) } finally {
    await run.api("session.interrupt", session)
    await run.api("session.wait", session)
  }
  expect(await current()).toMatchObject({ id: reply, error: { type: "aborted" }, model })
  return reply
}

async function turn(session: string, text: string, beforeStop?: (reply: string) => Promise<void>) {
  const prompt = id()
  expect(await run.api("session.prompt", session, { id: prompt, text, resume: true })).toMatchObject({ id: prompt, sessionID: session })
  return { prompt, reply: await interrupt(session, prompt, beforeStop) }
}

async function visit(session: string, check: (page: Page, observer: PhoneObserver) => Promise<void>) {
  const initial = await blankTargets(run.debugPort)
  const page = await run.open()
  try {
  const observer = await observePhone(page, run, initial)
    try {
      await page.injectOnNewDocument(`(() => {
        const opening = new MutationObserver(() => {
          const field = ${element(editor)}
          if (!field || !document.querySelector('.phone[data-phone-screen="focus"] .phone__page[aria-busy="false"]')) return
          window.firstReadyDraft = { inert: !!field.closest('[inert]'), disabled: field.disabled }
          opening.disconnect()
        })
        opening.observe(document, { subtree: true, childList: true, attributes: true, attributeFilter: ['aria-busy', 'inert'] })
        addEventListener('pagehide', () => opening.disconnect(), { once: true })
      })()`)
      await ready(page, run.url(session))
      await current(page, "focus")
      await settled(async () => observer.selected(session), () => "Expected the index and the selected Session's live track")
      await until(page, `${element(editor)}?.disabled === false`)
      expect(await page.evaluate("window.firstReadyDraft")).toEqual({ inert: false, disabled: false })
      await input(page, editor, draft)
      await page.pressEscape()
      await idle(page)
      await check(page, observer)
      expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
      expect(observer.duplicates()).toEqual([])
    } finally { await observer.close() }
  } finally { await page.close() }
}

async function press(page: Page, label: string, parent: string) {
  const button = named(label, parent)
  await until(page, `${button}?.matches(':enabled')`)
  await idle(page)
  const target = await point(page, button)
  expect(Math.min(target.width, target.height)).toBeGreaterThanOrEqual(44)
  await tap(page, button)
  await idle(page)
}

async function review(page: Page) {
  await until(page, `!!${named("Cancel", confirmation)} && document.activeElement === ${named("Cancel", confirmation)}`)
  expect(await page.evaluate(`document.querySelectorAll('dialog[open]').length`)).toBe(1)
  return page.evaluate(`${element(confirmation)}.innerText`, decodeString)
}

test("phone message actions: only the selected promoted input is deleted; cancel and reconnect preserve its queued neighbour", async () => {
  const title = "Unread messages"
  const session = await conversation(title)
  const text = "ตรวจข้อความนี้"
  const earlier = await turn(session, text)
  const chosen = await turn(session, text)
  const queued = id()
  await run.api("session.prompt", session, { id: queued, text, delivery: "queue", resume: false })
  const pending = await run.api("session.pending.list", session)
  const before = await messages(session)
  const original = before.find(message => message.id === chosen.prompt)
  expect(original).toMatchObject({ type: "user", text, metadata: { inputOrigin: "direct" } })
  expect(decodeRecord(original?.time).consumed).toBeUndefined()
  await visit(session, async (page, observer) => {
    await press(page, "Message actions", row(queued))
    expect(await page.evaluate(`[!!${named("Delete", actions)}, !!${named("Pending prompts", actions)}]`)).toEqual([false, true])
    await page.pressEscape()
    await until(page, `!${element(actions)}`)
    expect(await page.evaluate(`${named("Regenerate reply", row(chosen.reply))}?.disabled`)).toBe(true)
    await press(page, "Message actions", row(chosen.reply))
    expect(await page.evaluate(`${named("Regenerate reply", actions)}?.disabled`)).toBe(true)
    expect(await page.evaluate(`${element(actions)}.innerText`)).toContain("Finish or withdraw pending prompts")
    await page.pressEscape()
    await until(page, `!${element(actions)}`)
    await press(page, "Message actions", row(chosen.prompt))
    expect(await page.evaluate(`!!${named("Delete", actions)}`)).toBe(true)
    await press(page, "Delete", actions)
    const details = await review(page)
    for (const identity of [title, text, chosen.prompt]) expect(details).toContain(identity)
    expect(details).not.toContain(earlier.prompt)
    await press(page, "Cancel", confirmation)
    await until(page, `document.activeElement === ${named("Delete", actions)}`)
    expect(writes(observer)).toEqual([])
    expect(await messages(session)).toEqual(before)
    await press(page, "Delete", actions)
    await review(page)
    await page.setOffline(true)
    try {
      await settled(async () => observer.active().length === 0, () => "Offline kept the live connection")
      expect(await page.evaluate(`!!${named("Delete message", confirmation)}?.matches(':enabled')`)).toBe(false)
    } finally { await page.setOffline(false) }
    await settled(async () => observer.selected(session), () => "Chat did not reconnect")
    await until(page, `!!${element(`${actions} [role=alert]`)}`)
    expect(await page.evaluate(`${element(`${actions} [role=alert]`)}.innerText`)).toContain("Close this sheet and review the message again.")
    expect(await page.evaluate(`${element(editor)}.disabled`)).toBe(true)
    expect(await page.evaluate(`!!${named("Delete message", confirmation)}?.matches(':enabled')`)).toBe(false)
    await press(page, "Close Message actions", actions)
    await until(page, `!${element(actions)} && !!${element(row(chosen.prompt))}`)
    await until(page, `${element(editor)}?.disabled === false`)
    expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
    expect(writes(observer)).toEqual([])
    await press(page, "Message actions", row(chosen.prompt))
    await press(page, "Delete", actions)
    await review(page)
    await press(page, "Delete message", confirmation)
    await until(page, `!${element(actions)} && !${element(row(chosen.prompt))} && !!${element(row(earlier.prompt))} && !!${element(row(queued))}`)
    expect(writes(observer)).toEqual([["session.deleteMessage", session]])
    expect(await messages(session)).toEqual(before.filter(message => message.id !== chosen.prompt))
    expect(await run.api("session.pending.list", session)).toEqual(pending)
  })
}, caseLimit)

test("phone reply reactions: only settled outputs have controls; live ratings replace, persist, clear and never send a prompt", async () => {
  const session = await conversation("Rate the right reply")
  const first = await turn(session, "Earlier question")
  await visit(session, async (page, observer) => {
    const button = (key: string, name: string) => named(name, `${row(key)} ${reactions}`)
    const previous = row(first.reply)
    await until(page, `!!${element(previous)}`)
    expect(await page.evaluate(`document.querySelectorAll('${previous} ${reactions}').length`)).toBe(1)
    const last = await turn(session, "Last question", async reply => {
      await until(page, `!!${element(row(reply))}`)
      expect(await page.evaluate(`[!!${element(`${row(reply)} ${reactions}`)}, !!${named("Copy message", row(reply))}, !!${button(first.reply, "Good reply")}, !!${button(first.reply, "Regenerate reply")} ]`)).toEqual([false, false, true, false])
    })
    const latest = row(last.reply)
    const up = button(last.reply, "Good reply")
    const down = button(last.reply, "Bad reply")
    const rating = async (expected: "up" | "down" | undefined) => {
      await until(page, `${up}?.getAttribute('aria-pressed') === '${expected === "up"}' && ${down}?.getAttribute('aria-pressed') === '${expected === "down"}' && ${up}.matches(':enabled')`)
      const stored = await messages(session)
      expect(stored.find(item => item.id === last.reply)?.rating).toBe(expected)
      expect(stored.find(item => item.id === first.reply)?.rating).toBeUndefined()
    }
    await rating(undefined)
    expect(await page.evaluate(`Array.from(document.querySelectorAll('${reactions}'), group => [group.closest('[data-source-message]').dataset.sourceMessage, ...Array.from(group.querySelectorAll('button'), button => button.getAttribute('aria-label'))])`)).toEqual([
      [first.reply, "Good reply", "Bad reply"], [last.reply, "Good reply", "Bad reply", "Regenerate reply"],
    ])
    expect(await page.evaluate(`!!${named("Copy message", latest)}`)).toBe(true)
    await press(page, "Good reply", latest)
    await rating("up")
    await press(page, "Message actions", latest)
    expect(await page.evaluate(`${named("Good reply", actions)}?.getAttribute('aria-pressed')`)).toBe("true")
    await press(page, "Bad reply", actions)
    await until(page, `${named("Bad reply", actions)}?.getAttribute('aria-pressed') === 'true'`)
    await page.pressEscape()
    await until(page, `!${element(actions)}`)
    await rating("down")
    await page.setOffline(true)
    try {
      await settled(async () => !observer.active().length, () => "Expected the device to disconnect")
      await until(page, `!navigator.onLine && ${down}?.matches(':disabled')`)
      expect(await page.evaluate(`${down}.getAttribute('aria-pressed')`)).toBe("true")
    } finally { await page.setOffline(false) }
    await settled(async () => observer.selected(session), () => "Expected the same Session after reconnect")
    await rating("down")
    await page.setMobileViewport(320, 568)
    await page.setColorScheme("light")
    await page.setReducedMotion(true)
    await idle(page)
    expect(await page.evaluate(`document.querySelector('.phone__scroll').scrollWidth - document.querySelector('.phone__scroll').clientWidth`, decodeNumber)).toBe(0)
    await press(page, "Bad reply", latest)
    await rating(undefined)
    expect(writes(observer)).toEqual(Array.from({ length: 3 }, () => ["session.message.rate", session]))
    expect(observer.trace.filter(item => item.event === "fact" && item.kind === "session.message.rated")).toHaveLength(3)
  })
}, caseLimit)

test("phone reply regeneration: review names the prompt and changed file, rejects a stale review and admits one replacement", async () => {
  const file = "reply.txt"
  const helper = await run.create("Local changes for reply review")
  const shell = async (command: string) => {
    const key = id()
    await run.api("session.shell", helper, { id: key, command })
    expect((await messages(helper)).find(item => item.id === key)).toMatchObject({ command, exit: 0 })
  }
  await shell(`git init -q && printf before > ${file}`)
  const title = "Regenerate only this answer"
  const session = await conversation(title)
  const prompt = "Repeat from this exact question"
  const chosen = await turn(session, prompt, () => shell(`printf after > ${file}`))
  const contents = () => readFile(join(run.cwd, file), "utf8")
  const before = await messages(session)
  expect(before.find(item => item.id === chosen.reply)?.snapshot).toMatchObject({ files: [file] })
  await visit(session, async (page, observer) => {
    const reply = row(chosen.reply)
    const trigger = named("Regenerate reply", reply)
    await until(page, `!!${element(reply)}`)
    expect(await page.evaluate(`!!${trigger}`)).toBe(true)
    await press(page, "Regenerate reply", reply)
    const details = await review(page)
    for (const value of [title, prompt, file, "provider quota"]) expect(details).toContain(value)
    await press(page, "Cancel", confirmation)
    await until(page, `!${element(actions)} && document.activeElement === ${trigger}`)
    expect(await contents()).toBe("after")
    expect(await messages(session)).toEqual(before)
    await press(page, "Message actions", reply)
    await press(page, "Regenerate reply", actions)
    await review(page)
    await run.api("session.rename", session, { title: "Changed before regeneration" })
    await until(page, `!!${element(`${actions} [role=alert]`)} && !${named("Regenerate", confirmation)}?.matches(':enabled')`)
    expect(writes(observer)).toEqual([])
    expect(await contents()).toBe("after")
    await press(page, "Close Message actions", actions)
    await press(page, "Regenerate reply", reply)
    expect(await review(page)).toContain("Changed before regeneration")
    const start = observer.trace.length
    await press(page, "Regenerate", confirmation)
    const fresh = async () => (await messages(session)).filter(item => item.type === "user" && item.text === prompt && item.id !== chosen.prompt)
    await settled(async () => (await fresh()).length === 1, () => "Expected one new admission for the reviewed prompt")
    const next = decodeString((await fresh())[0]?.id)
    await interrupt(session, next)
    await until(page, `!${element(actions)} && !!${element(row(next))} && !${element(reply)} && !${element(row(chosen.prompt))}`)
    const after = await messages(session)
    expect(after.filter(item => item.id === chosen.prompt || item.id === chosen.reply)).toEqual([])
    expect(after.filter(item => item.type === "user").map(item => item.id)).toEqual([next])
    expect(await contents()).toBe("before")
    expect(writes(observer)).toEqual([["session.regenerate", session]])
    const sent = observer.trace.findIndex(entry => entry.event === "request" && entry.operation === "session.regenerate")
    const reads = observer.trace.slice(start, sent).filter(entry => entry.event === "request" && entry.sessionID === session).map(entry => entry.operation)
    expect(reads).toContain("session.pending.list")
    expect(reads).toContain("session.snapshot")
    expect(await run.api("session.pending.list", session)).toEqual([])
  })
}, caseLimit)
