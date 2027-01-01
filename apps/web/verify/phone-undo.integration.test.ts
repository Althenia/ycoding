import { expect, test } from "bun:test"
import { readFile, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { caseLimit, decodeArray, decodeRecord, decodeString, settled, until, type Page } from "./cdp"
import { current, editor, element, idle, input, named, ready, tap } from "./phone-connected-actions"
import { blankTargets, observePhone } from "./phone-connected-observer"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"

const title = "Restore this conversation"
const menu = (id: string) => element(`[data-message-id="${id}"] [data-message-menu]`)
const confirmation = element(".pd-confirm")
const messageID = () => `msg_${crypto.randomUUID().replaceAll("-", "")}`

async function press(page: Page, name: string) {
  await until(page, `${named(name)}?.disabled === false`)
  await idle(page)
  await tap(page, named(name))
  await idle(page)
}

async function review(page: Page, action: "restore" | "redo") {
  await press(page, `Review ${action}`)
  await current(page, "restore")
  await until(page, `document.activeElement === ${named("Cancel", ".pd-confirm")}`)
  const text = await page.evaluate(`${confirmation}.innerText`, decodeString)
  expect(text).toContain(title)
  return text
}

async function interrupted(run: PhoneRuntime, sessionID: string, text: string, change?: () => Promise<void>) {
  const id = messageID()
  const messages = async () => decodeArray(decodeRecord)(decodeRecord(await run.api("session.snapshot", sessionID)).messages)
  const reply = async () => {
    const rows = await messages()
    const index = rows.findIndex(row => row.type === "user" && row.id === id && row.text === text)
    return index < 0 ? undefined : rows.slice(index + 1).find(row => row.type === "assistant")
  }
  expect(await run.api("session.prompt", sessionID, { id, text, resume: true })).toMatchObject({ id, sessionID })
  await settled(async () => !!(await reply())?.retry, () => "No recorded Step waiting for the disconnected loopback provider")
  await change?.()
  await run.api("session.interrupt", sessionID)
  await run.api("session.wait", sessionID)
  const stopped = await reply()
  expect(stopped).toMatchObject({ error: { type: "aborted" }, model: { providerID: "offline", id: "local" } })
  expect(await run.api("session.pending.list", sessionID)).toEqual([])
  return { id, snapshot: decodeRecord(stopped?.snapshot) }
}

async function workspace(exercise: (run: PhoneRuntime, sessionID: string) => Promise<void>) {
  const run = await startPhoneRuntime()
  try {
    const model = { providerID: "offline", id: "local" }
    await writeFile(join(run.env.XDG_CONFIG_HOME, "ycoding", "ycoding.json"), JSON.stringify({
      model: "offline/local",
      efficiency: { title: "off" },
      providers: { offline: {
        name: "Disconnected loopback",
        package: "@ai-sdk/openai-compatible",
        settings: { baseURL: "http://127.0.0.1:0/v1" },
        models: { local: { name: "Offline", api: "chat", limit: { context: 200000, output: 8000 } } },
      } },
    }), { flag: "wx", mode: 0o600 })
    await run.restart()
    const session = decodeRecord(await run.api("session.create", undefined, { title, location: { directory: run.cwd }, model }))
    expect(session).toMatchObject({ title, model, location: { directory: run.cwd } })
    await exercise(run, decodeString(session.id))
  } finally {
    await run.close()
  }
}

async function phone(run: PhoneRuntime, sessionID: string, exercise: (page: Page, writes: () => unknown[]) => Promise<void>) {
  const targets = await blankTargets(run.debugPort)
  const page = await run.open()
  const observer = await observePhone(page, run, targets)
  try {
    await ready(page, run.url(sessionID))
    await run.verifyTelemetryOff(page)
    await current(page, "focus")
    await settled(async () => observer.selected(sessionID), () => "Expected one live track for the selected conversation")
    const writes = () => observer.trace.filter(row => row.event === "request" && /^session\.(revert\.|prompt$)/.test(String(row.operation))).map(row => [row.operation, row.sessionID])
    await exercise(page, writes)
    expect(observer.duplicates()).toEqual([])
  } finally {
    await observer.close().finally(() => page.close())
  }
}

test("phone Undo: Revert to here confirms the exact text-only prompt without a repository, cancels, stages once and redoes", async () => {
  await workspace(async (run, session) => {
    const prompt = "ทบทวนคำตอบ"
    const earlier = await interrupted(run, session, prompt)
    const chosen = await interrupted(run, session, prompt)
    expect(chosen.snapshot.unavailable).toContain("not a Git repository")
    const stored = async () => decodeRecord(await run.api("session.get", session))
    const original = await stored()
    const draft = "keep this draft"
    await phone(run, session, async (page, writes) => {
      await input(page, editor, draft)
      await page.pressEscape()
      await until(page, `Boolean(${menu(chosen.id)})`)
      await tap(page, menu(chosen.id))
      await press(page, "Revert to here")
      await current(page, "undo")
      expect(await page.evaluate(`Boolean(${named("Review restore")})`), await page.evaluate("document.body.innerText", decodeString)).toBe(true)
      const text = await review(page, "restore")
      expect(text).toContain(prompt)
      expect(text).toContain("No files will change.")
      expect(text).toContain("Undo conversation")
      expect(text).not.toContain("Restore files")
      await press(page, "Cancel")
      await current(page, "undo")
      expect(await stored()).toEqual(original)
      expect(writes()).toEqual([])
      await review(page, "restore")
      await run.api("session.revert.stage", session, { messageID: earlier.id, staged: "", files: true })
      await until(page, `!${confirmation} && Boolean(${named("Review changes")})`)
      expect((await stored()).revert).toMatchObject({ messageID: earlier.id, files: [] })
      await run.api("session.revert.clear", session, { staged: earlier.id })
      await press(page, "Review changes")
      await press(page, "Open conversation")
      await current(page, "focus")
      await until(page, `Boolean(${menu(chosen.id)})`)
      await tap(page, menu(chosen.id))
      await press(page, "Revert to here")
      await review(page, "restore")
      expect(writes()).toEqual([])
      await press(page, "Undo conversation")
      await until(page, `document.body.innerText.includes('Conversation undone. No files changed.')`)
      expect((await stored()).revert).toMatchObject({ messageID: chosen.id, files: [] })
      expect(writes()).toEqual([["session.revert.stage", session]])
      await press(page, "Review changes")
      await press(page, "Redo")
      const redo = await review(page, "redo")
      expect(redo).toContain(prompt)
      expect(redo).toContain("No files will change.")
      await press(page, "Redo conversation")
      await until(page, `document.body.innerText.includes('Conversation redone. No files changed.')`)
      expect((await stored()).revert).toBeUndefined()
      await press(page, "Open conversation")
      await current(page, "focus")
      expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
      expect(writes()).toEqual([["session.revert.stage", session], ["session.revert.clear", session]])
    })
  })
}, caseLimit)

test("phone Undo: a text prompt includes later Step snapshots only and Redo refuses a newer edit", async () => {
  await workspace(async (run, session) => {
    const worker = await run.create("Local file edits")
    const command = async (command: string) => {
      const id = messageID()
      await run.api("session.shell", worker, { id, command })
      const messages = decodeArray(decodeRecord)(decodeRecord(await run.api("session.snapshot", worker)).messages)
      expect(messages.find(row => row.id === id)).toMatchObject({ command, exit: 0 })
    }
    await command("git init -q && printf original > later.txt")
    const first = await interrupted(run, session, "Keep my earlier work", () => command("printf kept > earlier.txt"))
    expect(first.snapshot.files).toEqual(["earlier.txt"])
    const prompt = "Review the earlier work"
    const selected = await interrupted(run, session, prompt)
    expect(selected.snapshot.files).toEqual([])
    const last = await interrupted(run, session, "Only the later edit", () => command("printf changed > later.txt"))
    expect(last.snapshot.files).toEqual(["later.txt"])
    const stored = async () => decodeRecord(await run.api("session.get", session))
    const contents = async () => Promise.all(["earlier.txt", "later.txt"].map(path => readFile(join(run.cwd, path), "utf8")))
    await phone(run, session, async (page, writes) => {
      await press(page, "Run details")
      await press(page, "Captured changes")
      await press(page, "Undo changes")
      await current(page, "undo")
      expect(await page.evaluate(`Boolean(${named(prompt)})`), await page.evaluate("document.body.innerText", decodeString)).toBe(true)
      await press(page, prompt)
      const text = await review(page, "restore")
      expect(text).toContain(prompt)
      expect(text).toContain("later.txt")
      expect(text).not.toContain("earlier.txt")
      expect(text).not.toContain("No files will change.")
      expect(writes()).toEqual([])
      expect(await contents()).toEqual(["kept", "changed"])
      await press(page, "Restore files")
      await until(page, `document.body.innerText.includes('Undone: later.txt.')`)
      expect((await stored()).revert).toMatchObject({ messageID: selected.id, files: [{ file: "later.txt" }] })
      expect(await contents()).toEqual(["kept", "original"])
      await press(page, "Review changes")
      await press(page, "Redo")
      expect(await review(page, "redo")).toContain("later.txt")
      await command("printf newer > later.txt")
      await press(page, "Redo changes")
      await until(page, `${element('.phone__page [role="alert"]')}?.innerText.includes('Changed since Undo: later.txt')`)
      expect((await stored()).revert).toMatchObject({ messageID: selected.id, files: [{ file: "later.txt" }] })
      expect(await contents()).toEqual(["kept", "newer"])
      expect(writes()).toEqual([["session.revert.stage", session], ["session.revert.clear", session]])
    })
  })
}, caseLimit)
