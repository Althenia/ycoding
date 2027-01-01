import { expect, test } from "bun:test"
import { writeFile } from "node:fs/promises"
import { join } from "node:path"
import { caseLimit, decodeArray, decodeRecord, decodeString, settled, until, type Page } from "./cdp"
import { current, editor, element, idle, input, named, ready, screen, tap, typeText } from "./phone-connected-actions"
import { blankTargets, observePhone, type PhoneObserver } from "./phone-connected-observer"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"

const field = element(editor)
const stopping = `Array.from(document.querySelectorAll('.phone-compose [role=status]')).filter(node => node.getClientRects().length && node.innerText === 'Stopping the prompt you just sent…').length`
const title = "Selected work"
const writes = (observer: PhoneObserver) => observer.trace.filter(row => row.event === "request" && (row.operation === "session.prompt" || row.operation === "session.interrupt")).map(row => [row.operation, row.sessionID])
const messages = async (run: PhoneRuntime, id: string) => decodeArray(decodeRecord)(decodeRecord(await run.api("session.snapshot", id)).messages)

const draftState = (page: Page) => page.evaluate(`(() => {
  const field = ${field}
  return { screen: ${screen}, draft: field?.value, selection: [field?.selectionStart, field?.selectionEnd],
    focused: document.activeElement === field, stopping: ${stopping} }
})()`)

async function connected(exercise: (run: PhoneRuntime, page: Page, observer: PhoneObserver, session: string) => Promise<void>) {
  const run = await startPhoneRuntime()
  try {
    await writeFile(join(run.env.XDG_CONFIG_HOME, "ycoding", "ycoding.json"), JSON.stringify({
      model: "offline/local", efficiency: { title: "off" },
      providers: { offline: {
        name: "Disconnected loopback", package: "@ai-sdk/openai-compatible",
        settings: { baseURL: "http://127.0.0.1:0/v1" },
        models: { local: { name: "Offline", api: "chat", limit: { context: 200000, output: 8000 } } },
      } },
    }), { flag: "wx", mode: 0o600 })
    await run.restart()
    const session = decodeString(decodeRecord(await run.api("session.create", undefined, {
      title, location: { directory: run.cwd }, model: { providerID: "offline", id: "local" },
    })).id)
    const initial = await blankTargets(run.debugPort)
    const page = await run.open()
    const observer = await observePhone(page, run, initial)
    try {
      await ready(page, run.url(session))
      await run.verifyTelemetryOff(page)
      await current(page, "focus")
      await settled(async () => observer.selected(session), () => "Missing selected live track")
      await until(page, `${field}?.disabled === false && !document.querySelector('.phone-compose__notes [role=status]')`)
      await exercise(run, page, observer, session)
      expect(observer.duplicates()).toEqual([])
    } finally {
      await observer.close().finally(() => page.close())
    }
  } finally {
    await run.close()
  }
}

async function reconnect(page: Page, observer: PhoneObserver, session: string, whileOffline: () => Promise<void>) {
  const generation = observer.generation()
  try {
    await page.notifyOffline()
    await until(page, "!navigator.onLine")
    await settled(
      async () => observer.trace.some(row => row.event === "close" && row.generation === generation),
      () => "The browser reported offline but the selected relay socket did not close",
    )
    await page.setOffline(true)
    await settled(async () => observer.active().length === 0, () => "The old relay connection is still active")
    await whileOffline()
    expect(observer.generation()).toBe(generation)
  } finally {
    await page.setOffline(false)
  }
  await until(page, "navigator.onLine")
  await settled(async () => observer.generation() > generation && observer.selected(session), () => "The selected chat did not reconnect")
}

async function press(page: Page, name: string, parent = "") {
  const control = named(name, parent)
  await until(page, `${control}?.disabled === false`)
  await idle(page)
  await tap(page, control)
}

test("phone W196: suggestions and a sheet get Escape first; one stop survives delayed admission without moving the next draft", async () => {
  await connected(async (run, page, observer, session) => {
    const prompt = "stop this prompt"
    const draft = "/goal next words"
    await input(page, editor, prompt)
    await reconnect(page, observer, session, async () => {
      await until(page, `document.body.innerText.includes('Send queues your message in this window.')`)
      await press(page, "Send")
      await until(page, `${field}?.value === '' && !${field}.disabled`)
      await tap(page, field)
      await until(page, `document.activeElement === ${field}`)
      await page.pressKey("Escape", "Escape", 27, undefined, 8)
      expect(await page.evaluate(stopping)).toBe(0)
      await press(page, "Attach")
      await until(page, `Boolean(document.querySelector('dialog[open][aria-label="Add context"]'))`)
      await page.pressEscape()
      await until(page, `!document.querySelector('dialog[open]')`)
      await current(page, "focus")
      expect(await page.evaluate(stopping)).toBe(0)
      await input(page, editor, "/goal")
      await until(page, `${field}.getAttribute('aria-expanded') === 'true'`)
      await page.pressEscape()
      expect(await page.evaluate(`[${field}.getAttribute('aria-expanded'),document.activeElement === ${field},${stopping}]`)).toEqual(["false", true, 0])
      await typeText(page, " next words")
      await page.pressKey("ArrowLeft", "ArrowLeft", 37, undefined, 8)
      const retained = { screen: "focus", draft, selection: [draft.length - 1, draft.length], focused: true }
      expect(await draftState(page)).toEqual({ ...retained, stopping: 0 })
      await page.pressEscape()
      expect(await draftState(page)).toEqual({ ...retained, stopping: 1 })
      await page.pressKey("Escape", "Escape", 27, undefined, 8)
      expect(await draftState(page)).toEqual({ ...retained, stopping: 1 })
      await page.pressEscape()
      expect(await draftState(page)).toEqual({ ...retained, stopping: 1 })
      expect(writes(observer)).toEqual([])
      expect(await messages(run, session)).toEqual([])
    })
    await settled(async () => observer.trace.some(row => row.kind === "session.execution.interrupted" && row.track === `session/${session}/live`), () => "The queued stop did not interrupt the selected execution")
    await run.api("session.wait", session)
    expect(writes(observer)).toEqual([["session.prompt", session], ["session.interrupt", session]])
    expect(await draftState(page)).toMatchObject({ screen: "focus", draft, stopping: 0 })
    const rows = await messages(run, session)
    const pending = decodeArray(decodeRecord)(await run.api("session.pending.list", session))
    const sent = rows.filter(row => row.type === "user").map(row => row.text)
    expect([...sent, ...pending.map(row => decodeRecord(row.data).text)]).toEqual([prompt])
  })
}, caseLimit)

async function start(run: PhoneRuntime, session: string, text: string) {
  const id = `msg_${crypto.randomUUID().replaceAll("-", "")}`
  expect(await run.api("session.prompt", session, { id, text, resume: true })).toMatchObject({ id, sessionID: session })
  await settled(async () => (await messages(run, session)).at(-1)?.retry !== undefined, () => "No active Step waiting for the disconnected loopback provider")
}

async function review(page: Page, session: string) {
  await press(page, "Run details", ".phone__header")
  await press(page, "Stop run", "dialog[open]")
  await current(page, "stop")
  await until(page, `document.activeElement === ${named("Cancel", ".pd-confirm")}`)
  const text = await page.evaluate(`${element(".pd-confirm")}.innerText`, decodeString)
  expect(text).toContain(title)
  expect(text).toContain(session)
}

test("phone Stop: recover an unobserved foreground run, retire a replaced confirmation and stop only the reviewed execution", async () => {
  await connected(async (run, page, observer, session) => {
    await press(page, "Run details", ".phone__header")
    await until(page, `Boolean(${named("Timeline", "dialog[open]")})`)
    expect(await page.evaluate(`Boolean(${named("Stop run")})`)).toBe(false)
    await press(page, "Close Run details")
    await current(page, "focus")
    await reconnect(page, observer, session, () => start(run, session, "first run"))
    await review(page, session)
    await press(page, "Cancel", ".pd-confirm")
    await current(page, "focus")
    expect(writes(observer)).toEqual([])
    await review(page, session)
    await reconnect(page, observer, session, async () => {
      await until(page, `!${named("Stop task")} || ${named("Stop task")}.disabled`)
      await run.api("session.interrupt", session)
      await run.api("session.wait", session)
      await start(run, session, "replacement run")
    })
    await current(page, "stop")
    await until(page, `document.body.innerText.includes('The selected target changed')`)
    expect(await page.evaluate(`Boolean(${named("Stop task")})`)).toBe(false)
    expect(writes(observer)).toEqual([])
    expect(decodeRecord(await run.api("session.active"))[session]).toMatchObject({ type: "running" })
    await press(page, "Back", ".phone__header")
    await current(page, "focus")
    await review(page, session)
    await press(page, "Stop task", ".pd-confirm")
    await settled(async () => {
      const sent = observer.trace.find(row => row.event === "request" && row.operation === "session.interrupt" && row.sessionID === session)
      return sent && observer.trace.some(row => row.event === "result" && row.generation === sent.generation && row.request === sent.request && row.outcome === "success")
    }, () => "Missing interrupt receipt for the reviewed execution")
    await run.api("session.wait", session)
    await until(page, `${screen} === 'focus'`)
    await current(page, "focus")
    expect(writes(observer)).toEqual([["session.interrupt", session]])
    expect(decodeRecord(await run.api("session.active"))[session]).toBeUndefined()
    expect((await messages(run, session)).at(-1)).toMatchObject({ type: "assistant", error: { type: "aborted" } })
  })
}, caseLimit)
