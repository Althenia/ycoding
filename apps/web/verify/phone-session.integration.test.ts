import { expect, test } from "bun:test"
import { mkdir, readFile } from "node:fs/promises"
import { join } from "node:path"
import { blankTargets, observePhone } from "./phone-connected-observer"
import { caseLimit, decodeArray, decodeCDPMessage, decodeNumber, decodeRecord, decodeString, settled, until, type Page } from "./cdp"
import { current, editor, element, idle, named, ready, screen, tap } from "./phone-connected-actions"
import { startPhoneRuntime, type PhoneRuntime } from "./phone-connected-runtime"

const title = 'input[aria-label="Session title"]'
const row = (id: string) => element(`[data-session-id="${id}"]`)
const blob = 'a[aria-label="Open preview"]'
const readBlob = (url: string) => `fetch(${JSON.stringify(url)}).then(async response => ({type: response.headers.get('Content-Type'), body: await response.text()}), () => null)`

async function click(page: Page, name: string) {
  await until(page, `Boolean(${named(name)})`)
  await idle(page)
  await tap(page, named(name))
}

async function replace(page: Page, selector: string, text: string) {
  await until(page, `Boolean(${element(selector)})`)
  await page.evaluate(`(() => {
    const input = ${element(selector)}
    input.focus()
    input.value = ${JSON.stringify(text)}
    input.dispatchEvent(new InputEvent('input', { bubbles:true, inputType:'insertText' }))
  })()`)
}

async function workspace(name: string, run: (page: Page, id: string, api: Awaited<ReturnType<typeof startPhoneRuntime>>["api"]) => Promise<void>) {
  const runtime = await startPhoneRuntime()
  try {
    const id = await runtime.create(name)
    const page = await runtime.open()
    try {
      await ready(page, runtime.url(id))
      await current(page, "focus")
      await until(page, `Boolean(${element(editor)}) && document.body.innerText.includes(${JSON.stringify(name)})`)
      await run(page, id, runtime.api)
    } finally {
      await page.close()
    }
  } finally {
    await runtime.close()
  }
}

test("phone Session: explicit private preview excludes attachments until selected, has inert bytes and revokes on exit", async () => {
  await workspace("Local preview", async (page, id, api) => {
    const text = '<img src="/should-not-load" onerror="document.title=0"> สวัสดี'
    const message = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    await api("session.prompt", id, { id: message, text, delivery: "queue", resume: false, files: [{ uri: "data:text/plain;base64,UHJpdmF0ZQ==", name: "original-note.txt" }] })
    await until(page, `Boolean(document.querySelector('[data-message-id="${message}"]'))`)
    await click(page, "More")
    await click(page, "Share")
    await current(page, "share")
    expect(await page.evaluate(`Boolean(${element(blob)})`)).toBe(false)
    expect(await page.evaluate(`${named("Include artifacts")}.getAttribute('aria-checked')`)).toBe("false")
    const create = async () => {
      await click(page, "Create preview link")
      await until(page, `${element(blob)}?.href?.startsWith('blob:')`)
      const href = await page.evaluate(`${element(blob)}.href`, decodeString)
      const content = await page.evaluate(readBlob(href), decodeRecord)
      expect(decodeString(content.type).split(";")[0]).toBe("text/plain")
      const body = decodeString(content.body)
      expect(body).toContain(text)
      expect(body).not.toContain("data:text/plain")
      return { href, body }
    }
    const first = await create()
    expect(first.body).not.toContain("original-note.txt")
    expect(first.body).not.toContain("Private")
    await click(page, "Revoke link")
    expect(await page.evaluate(readBlob(first.href))).toBeNull()
    await click(page, "Include artifacts")
    const second = await create()
    expect(second.href).not.toBe(first.href)
    expect(second.body).toContain("original-note.txt")
    await click(page, "Back")
    await current(page, "focus")
    expect(await page.evaluate(readBlob(second.href))).toBeNull()
    expect(await page.evaluate(`performance.getEntriesByType('resource').filter(item=>item.name.endsWith('/should-not-load'))`)).toEqual([])
    expect(decodeRecord(await api("session.get", id))).toMatchObject({ id, title: "Local preview" })
  })
}, caseLimit)

async function withDownloads(run: (runtime: PhoneRuntime, save: (page: Page, label: string, name: string) => Promise<string>, downloads: () => string[]) => Promise<void>) {
  const runtime = await startPhoneRuntime()
  try {
    const directory = join(runtime.root, "downloads")
    await mkdir(directory, { mode: 0o700 })
    const socket = new WebSocket(runtime.endpoint)
    const started = new Map<string, string>()
    const finished = new Map<string, Record<string, unknown>>()
    try {
      await new Promise<void>((resolve, reject) => {
        socket.onopen = () => socket.send(JSON.stringify({ id: 1, method: "Browser.setDownloadBehavior", params: { behavior: "allow", downloadPath: directory, eventsEnabled: true } }))
        socket.onerror = () => reject(new Error("Could not set up private downloads"))
        socket.onmessage = event => {
          const message = decodeRecord(JSON.parse(String(event.data)))
          const reply = decodeCDPMessage(message)
          if (reply?.id === 1) return reply.error ? reject(new Error(reply.error)) : resolve()
          if (message.method === "Browser.downloadWillBegin") {
            const item = decodeRecord(message.params)
            started.set(decodeString(item.guid), decodeString(item.suggestedFilename))
          }
          if (message.method === "Browser.downloadProgress") {
            const item = decodeRecord(message.params)
            if (item.state !== "inProgress") finished.set(decodeString(item.guid), item)
          }
        }
      })
      const downloads = () => Array.from(started.values())
      const expected: string[] = []
      await run(runtime, async (page, label, name) => {
        const path = join(directory, name)
        expect(await Bun.file(path).exists()).toBe(false)
        const prior = new Set(started.keys())
        await until(page, `${named(label)}?.disabled === false`)
        await click(page, label)
        const fresh = () => [...started.keys()].filter(id => !prior.has(id))
        await settled(async () => {
          if (fresh().some(id => finished.has(id))) return true
          const failure = await page.evaluate(`${element('.phone-notice[role="alert"]')}?.innerText`)
          if (typeof failure === "string") throw new Error(`${name}: ${failure}`)
          return false
        }, () => `Chrome never finished ${name}`)
        expect(fresh()).toHaveLength(1)
        const guid = fresh()[0]!
        expect(started.get(guid)).toBe(name)
        expect(finished.get(guid)?.state).toBe("completed")
        const file = Bun.file(path)
        expect(await file.exists()).toBe(true)
        const bytes = await readFile(path)
        const received = decodeNumber(finished.get(guid)?.receivedBytes)
        expect((await file.stat()).size).toBe(received)
        expect(bytes.length).toBe(received)
        expected.push(name)
        return new TextDecoder("utf-8", { fatal: true }).decode(bytes)
      }, downloads)
      expect(downloads()).toEqual(expected)
    } finally { socket.close() }
  } finally { await runtime.close() }
}

test("phone Session: Export saves only the chosen shell attempt, command, output and nonzero exit in each format", async () => {
  await withDownloads(async (runtime, save) => {
    const name = "One command"
    const session = await runtime.create(name)
    const command = "cat result.txt; exit 7"
    const output = "ผลลัพธ์ 🌍\n<not-markup>\n```\n"
    const earlier = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    const chosen = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    for (const id of [earlier, chosen]) {
      await Bun.write(join(runtime.cwd, "result.txt"), id === earlier ? "other attempt" : output)
      await runtime.api("session.shell", session, { id, command })
    }
    const before = decodeRecord(await runtime.api("message.list", session)).data
    const rows = decodeArray(decodeRecord)(before)
    expect(rows.map(row => [row.id, row.command, row.exit, decodeRecord(row.output).output])).toEqual([[earlier, command, 7, "other attempt"], [chosen, command, 7, output]])
    const shellID = decodeString(rows[1]?.shellID)
    expect(shellID).not.toBe(rows[0]?.shellID)
    const page = await runtime.open(320, 568)
    try {
      await ready(page, runtime.url(session))
      await runtime.verifyTelemetryOff(page)
      const draft = "Unsent local draft"
      await replace(page, editor, draft)
      const menu = element(`[data-message-id="${chosen}"] [data-message-menu]`)
      await until(page, `Boolean(${menu})`)
      await tap(page, menu)
      await click(page, "Export")
      await current(page, "export")
      const text = await save(page, "Plain text", `${name}.txt`)
      expect(text).toContain(command)
      expect(text).toContain(output)
      expect(text).toContain("Exit 7")
      expect(text).not.toContain("other attempt")
      expect(text).not.toContain(draft)
      const md = await save(page, "Markdown", `${name}.md`)
      expect(md).toContain("## Shell")
      expect(md).toContain(command)
      expect(md).toContain(output)
      expect(md).toContain(`\`\`\`\`\n${output}\`\`\`\``)
      expect(md).toContain("Exit 7")
      expect(md).not.toContain("other attempt")
      const json = decodeRecord(JSON.parse(await save(page, "Structured data", `${name}.json`)))
      expect(json).toEqual({ title: name, messages: [{ id: chosen, author: "Shell", shellID, command, output, status: "exited", exit: 7 }] })
      await click(page, "Back")
      await current(page, "focus")
      expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
      expect(decodeRecord(await runtime.api("message.list", session)).data).toEqual(before)
    } finally { await page.close() }
  })
}, caseLimit)

test("phone Session: Export and Share read older retained rows and the entire paged shell output without moving Focus", async () => {
  await withDownloads(async (runtime, save) => {
    const name = "Retained history"
    const session = await runtime.create(name)
    const ids = Array.from({ length: 102 }, () => `msg_${crypto.randomUUID().replaceAll("-", "")}`)
    const first = ids[0]!
    const paged = ids[100]!
    const last = ids.at(-1)!
    const count = 1_048_575
    const output = "x".repeat(count) + "🌍"
    const complete = "y".repeat(count) + "🌍" + "z".repeat(65_535) + "🌍 จุดสิ้นสุด\n"
    await Bun.write(join(runtime.cwd, "first.txt"), output)
    await Bun.write(join(runtime.cwd, "paged.txt"), complete)
    for (const [index, id] of ids.entries()) {
      const command = id === first ? "cat first.txt" : id === paged ? "cat paged.txt" : `printf 'answer-%03d\\n' ${id === last ? 100 : index}`
      await runtime.api("session.shell", session, { id, command })
    }
    const newest = decodeRecord(await runtime.api("session.snapshot", session))
    expect(decodeArray(decodeRecord)(newest.messages).map(row => row.id)).toEqual(ids.slice(-100))
    expect(decodeString(newest.before).length).toBeGreaterThan(0)
    const stored = decodeArray(decodeRecord)(decodeRecord(await runtime.api("message.list", session)).data)
    expect(stored.map(row => row.id)).toEqual(ids)
    expect(decodeRecord(stored[0]?.output).output === output).toBe(true)
    const head = decodeRecord(stored[100]?.output)
    expect(head.cursor).toBe(count + 4)
    expect(head.cursor).toBeLessThan(Buffer.byteLength(complete) - 65_536)
    expect(head.size).toBe(Buffer.byteLength(complete))
    const queued = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    await runtime.api("session.prompt", session, { id: queued, text: "Waiting for review", delivery: "queue", resume: false, files: [{ uri: "data:text/plain;base64,UHJpdmF0ZQ==", name: "private-file.txt" }] })
    const pending = await runtime.api("session.pending.list", session)
    const page = await runtime.open()
    try {
      await ready(page, runtime.url(session))
      await runtime.verifyTelemetryOff(page)
      await page.setColorScheme("light")
      await page.setReducedMotion(true)
      await until(page, `Boolean(${element(`[data-message-id="${queued}"]`)} && ${element(`[data-message-id="${last}"]`)})`)
      const draft = "Only on this phone"
      await replace(page, editor, draft)
      await idle(page)
      const place = `Math.round(${element(`[data-message-id="${last}"]`)}.getBoundingClientRect().top)`
      const top = await page.evaluate(place, decodeNumber)
      await click(page, "More")
      await click(page, "Export")
      await current(page, "export")
      const raw = await save(page, "Structured data", `${name}.json`)
      const records = decodeArray(decodeRecord)(decodeRecord(JSON.parse(raw)).messages)
      expect(records.map(row => row.id)).toEqual([...ids, queued])
      expect(records[0]?.id).toBe(first)
      expect(records[0]?.output === output).toBe(true)
      expect(records[100]?.output === complete).toBe(true)
      expect(records.slice(0, -1).map(row => [row.shellID, row.command, row.exit, row.status])).toEqual(stored.map(row => [row.shellID, row.command, row.exit, row.status]))
      expect(records.at(-1)).toEqual({ id: queued, author: "You", text: "Waiting for review" })
      for (const secret of ["private-file.txt", "data:text/plain", "UHJpdmF0ZQ==", draft]) expect(raw.includes(secret)).toBe(false)
      await click(page, "Back")
      await current(page, "focus")
      await until(page, `${place} === ${top}`)
      await click(page, "More")
      await click(page, "Share")
      await current(page, "share")
      await click(page, "Create preview link")
      await until(page, `${element(blob)}?.href?.startsWith('blob:')`)
      const href = await page.evaluate(`${element(blob)}.href`, decodeString)
      const preview = decodeString((await page.evaluate(readBlob(href), decodeRecord)).body)
      expect(preview.includes(output)).toBe(true)
      expect(preview.includes(complete)).toBe(true)
      expect(Array.from(preview.matchAll(/answer-\d{3}/g), match => match[0])).toEqual(Array.from({ length: 100 }, (_, index) => `answer-${String(index + 1).padStart(3, "0")}`))
      expect(preview.endsWith("Waiting for review")).toBe(true)
      for (const secret of ["private-file.txt", "data:text/plain", "UHJpdmF0ZQ==", draft]) expect(preview.includes(secret)).toBe(false)
      await click(page, "Include artifacts")
      expect(await page.evaluate(readBlob(href))).toBeNull()
      await click(page, "Back")
      await current(page, "focus")
      await until(page, `${place} === ${top}`)
      expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
      expect(await runtime.api("session.pending.list", session)).toEqual(pending)
      expect(decodeRecord(await runtime.api("session.snapshot", session)).before).toBe(newest.before)
    } finally { await page.close() }
  })
}, caseLimit)

test("phone Session: Export and Share refuse a missing shell tail without blocking a complete message", async () => {
  await withDownloads(async (runtime, save, downloads) => {
    const name = "Expired capture"
    const session = await runtime.create(name)
    const ids = Array.from({ length: 26 }, () => `msg_${crypto.randomUUID().replaceAll("-", "")}`)
    const output = "x".repeat(1_048_575) + "🌍 จุดสิ้นสุด\n"
    const latest = "a".repeat(1_048_576) + "b".repeat(65_536) + "retained-025\n"
    await Bun.write(join(runtime.cwd, "expired.txt"), output)
    await Bun.write(join(runtime.cwd, "latest.txt"), latest)
    for (const [index, id] of ids.entries()) {
      const command = index === 0 ? "cat expired.txt" : id === ids.at(-1) ? "cat latest.txt" : `printf 'retained-%03d' ${index}`
      await runtime.api("session.shell", session, { id, command })
    }
    const snapshot = decodeRecord(await runtime.api("session.snapshot", session))
    const rows = decodeArray(decodeRecord)(snapshot.messages)
    expect(rows.map(row => row.id)).toEqual(ids)
    const head = decodeRecord(rows[0]?.output)
    expect(head.cursor).toBeLessThan(Buffer.byteLength(output))
    expect(head.size).toBe(Buffer.byteLength(output))
    expect(decodeRecord(rows.at(-1)?.output).cursor).toBeLessThan(Buffer.byteLength(latest) - 65_536)
    const page = await runtime.open()
    try {
      await ready(page, runtime.url(session))
      await runtime.verifyTelemetryOff(page)
      await replace(page, editor, "Keep this draft")
      for (const [action, label] of [["Export", "Plain text"], ["Share", "Create preview link"]] as const) {
        await click(page, "More")
        await click(page, action)
        await current(page, action.toLowerCase())
        await click(page, label)
        await until(page, `${element('.phone__page .phone-notice[role="alert"]')}?.innerText.includes('The machine no longer has the full output of this command.')`)
        expect(await page.evaluate(`${named(label)}.disabled || !!${element(blob)}`)).toBe(false)
        expect(downloads()).toEqual([])
        await click(page, "Back")
        await current(page, "focus")
      }
      const menu = element(`[data-message-id="${ids.at(-1)}"] [data-message-menu]`)
      await until(page, `Boolean(${menu})`)
      await tap(page, menu)
      await click(page, "Export")
      await current(page, "export")
      const result = await save(page, "Plain text", `${name}.txt`)
      expect(result === `Shell · Exit 0\ncat latest.txt\n\n${latest}`).toBe(true)
      await click(page, "Back")
      await current(page, "focus")
      expect(await page.evaluate(`${element(editor)}.value`)).toBe("Keep this draft")
      expect(decodeRecord(await runtime.api("session.snapshot", session)).watermark).toEqual(snapshot.watermark)
    } finally { await page.close() }
  })
}, caseLimit)

test("phone Session: Export cancels an oversized record, retries once and keeps a queued attachment separate from Share", async () => {
  await withDownloads(async (runtime, save, downloads) => {
    const name = "Original and private"
    const session = await runtime.create(name)
    const id = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    const message = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    const file = "queued-original.txt"
    const command = "dd if=/dev/zero bs=750000 count=1 2>/dev/null | LC_ALL=C tr '\\000' '\\377'; printf 'ต้น%sฉบับ\\n' '🌍'"
    await runtime.api("session.shell", session, { id, command })
    await runtime.api("session.prompt", session, { id: message, text: "Review this document", delivery: "queue", resume: false, files: [{ uri: "data:text/plain;base64,UHJpdmF0ZQ==", name: file }] })
    const pending = await runtime.api("session.pending.list", session)
    const snapshot = decodeRecord(await runtime.api("session.snapshot", session))
    const body = decodeString(decodeRecord(decodeArray(decodeRecord)(snapshot.messages).find(row => row.id === id)?.output).output)
    expect(Buffer.byteLength(body)).toBeGreaterThan(2_097_152)
    expect(body === "�".repeat(750_000) + "ต้น🌍ฉบับ\n").toBe(true)
    const targets = await blankTargets(runtime.debugPort)
    const page = await runtime.open()
    const observer = await observePhone(page, runtime, targets)
    const slices = () => observer.trace.filter(item => item.operation === "session.message" && item.sessionID === session).length
    const cancel = async (label: string) => {
      const previous = downloads()
      const before = slices()
      await click(page, label)
      await until(page, `${named(label)}?.disabled && !!${named("Cancel")}`)
      await settled(async () => slices() > before, () => "No oversized message read started")
      await tap(page, named("Cancel"))
      await until(page, `${named(label)}?.disabled === false`)
      expect(await page.evaluate(`!!${element(blob)} || !!${named("Cancel")}`)).toBe(false)
      expect(downloads()).toEqual(previous)
    }
    try {
      await ready(page, runtime.url(session))
      await runtime.verifyTelemetryOff(page)
      await until(page, `Boolean(${element(`[data-message-id="${message}"]`)})`)
      const draft = "Not part of the export"
      await replace(page, editor, draft)
      await click(page, "More")
      await click(page, "Export")
      await current(page, "export")
      await cancel("Plain text")
      const before = slices()
      const result = await save(page, "Plain text", `${name}.txt`)
      expect(slices() - before).toBeGreaterThan(1)
      expect(result.includes(body)).toBe(true)
      expect(result.includes("[Shortened:")).toBe(false)
      expect(result.includes(file)).toBe(false)
      expect(result.includes(draft)).toBe(false)
      expect(result.endsWith("Review this document")).toBe(true)
      await click(page, "Single attachment")
      expect(await save(page, file, file)).toBe("Private")
      await click(page, "Back")
      await current(page, "focus")
      await click(page, "More")
      await click(page, "Share")
      await current(page, "share")
      await cancel("Create preview link")
      await click(page, "Create preview link")
      await until(page, `${element(blob)}?.href?.startsWith('blob:')`)
      const href = await page.evaluate(`${element(blob)}.href`, decodeString)
      const text = decodeString((await page.evaluate(readBlob(href), decodeRecord)).body)
      expect(text.includes(body)).toBe(true)
      expect(text.includes(file)).toBe(false)
      expect(text.includes("Private")).toBe(false)
      expect(text === result).toBe(true)
      await page.setOffline(true)
      try {
        await until(page, `!navigator.onLine && !${element(blob)} && ${named("Create preview link")}?.disabled`)
        expect(await page.evaluate(readBlob(href))).toBeNull()
      } finally { await page.setOffline(false) }
      await click(page, "Back")
      await current(page, "focus")
      await until(page, `${element(editor)}?.disabled === false`)
      expect(await page.evaluate(`!!${element(blob)}`)).toBe(false)
      expect(await page.evaluate(`${element(editor)}.value`)).toBe(draft)
      expect(observer.duplicates()).toEqual([])
      expect(await runtime.api("session.pending.list", session)).toEqual(pending)
      expect(decodeRecord(await runtime.api("session.snapshot", session)).watermark).toEqual(snapshot.watermark)
    } finally { await observer.close().finally(() => page.close()) }
  })
}, caseLimit)

test("phone Session: title rules, pin, archive, recoverable removal, Undo and direct restore use the chosen record", async () => {
  await workspace("Original title", async (page, id, api) => {
    await click(page, "More")
    await click(page, "Rename")
    await current(page, "rename")
    for (const raw of ["   ", "a\u0007b", "ก".repeat(257)]) {
      await replace(page, title, raw)
      expect(await page.evaluate(`${named("Save title")}.disabled`)).toBe(true)
      expect(decodeRecord(await api("session.get", id)).title).toBe("Original title")
    }
    const next = "ก".repeat(256)
    await replace(page, title, next)
    await click(page, "Save title")
    const get = async () => decodeRecord(await api("session.get", id))
    await settled(async () => (await get()).title === next, () => "The approved 256-character title did not reach the original Session")
    await until(page, `${screen}==='focus'`)
    await click(page, "More")
    await click(page, "Pin")
    await settled(async () => typeof decodeRecord((await get()).time).pinned === "number", () => "The selected Session was not pinned")
    await click(page, "More")
    await click(page, "Archive")
    await until(page, `${screen}==='sessions' && !${row(id)} && Boolean(${named("Undo")})`)
    const archived = decodeRecord((await get()).time)
    expect(typeof archived.archived).toBe("number")
    expect(archived.removed).toBeUndefined()
    await click(page, "Undo")
    await until(page, `Boolean(${row(id)})`)
    await click(page, `Manage ${next}`)
    await click(page, "Remove from workspace")
    await click(page, "Cancel")
    await current(page, "sessions")
    expect(await page.evaluate(`Boolean(${row(id)})`)).toBe(true)
    await click(page, `Manage ${next}`)
    await click(page, "Remove from workspace")
    await click(page, "Remove here")
    await until(page, `${screen}==='sessions' && !${row(id)} && Boolean(${named("Undo")})`)
    expect(typeof decodeRecord((await get()).time).removed).toBe("number")
    await click(page, "Removed")
    await click(page, `Restore ${next}`)
    await click(page, "Back")
    await until(page, `${screen}==='sessions' && Boolean(${row(id)})`)
    const restored = await get()
    expect(restored).toMatchObject({ id, title: next })
    expect(decodeRecord(restored.time).removed).toBeUndefined()
    expect(decodeRecord(restored.time).archived).toBeUndefined()
  })
}, caseLimit)

test("phone Session: a stashed draft survives tab changes, restore never sends and discard requires its own confirmation", async () => {
  await workspace("Draft owner", async (page, id, api) => {
    const text = "Local only\nทดสอบข้อความ"
    await replace(page, editor, text)
    const file = "keep-draft.txt"
    await page.evaluate(`(() => {
      const transfer = new DataTransfer()
      transfer.items.add(new File(['draft only'], ${JSON.stringify(file)}, {type:'text/plain'}))
      ${element(editor)}.dispatchEvent(new ClipboardEvent('paste', {bubbles:true,cancelable:true,clipboardData:transfer}))
    })()`)
    await until(page, `Boolean(${named("Remove " + file)})`)
    await click(page, "Attach")
    await click(page, "Paste text")
    await current(page, "editor")
    const area = 'textarea[aria-label="Prompt"]'
    expect(await page.evaluate(`${element(area)}.value`)).toBe(text)
    await click(page, "Stash draft")
    await current(page, "stash")
    await click(page, "Explore")
    expect(await page.evaluate(`document.body.innerText.includes('Local only')`)).toBe(false)
    await click(page, "Chats")
    await current(page, "stash")
    await click(page, "Restore draft")
    await until(page, `${screen}==='focus' && ${element(editor)}?.value === ${JSON.stringify(text)}`)
    expect(await page.evaluate(`Boolean(${named("Remove " + file)})`)).toBe(true)
    await click(page, "Attach")
    await click(page, "Paste text")
    await click(page, "Discard local draft")
    await click(page, "Cancel")
    await current(page, "editor")
    expect(await page.evaluate(`${element(area)}.value`)).toBe(text)
    await click(page, "Discard local draft")
    await click(page, "Discard")
    await until(page, `${screen}==='focus' && ${element(editor)}?.value === ''`)
    expect(await page.evaluate(`Boolean(${named("Remove " + file)})`)).toBe(false)
    expect(decodeRecord(await api("session.snapshot", id)).messages).toEqual([])
  })
}, caseLimit)

test("phone Session: the original large message pages as text, keeps its place on reconnect and finds exact bytes on both layouts", async () => {
  const runtime = await startPhoneRuntime()
  try {
    const session = await runtime.create("Read original text")
    const message = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    const count = 750000
    const command = `printf '**not Markdown**\\n'; dd if=/dev/zero bs=${count} count=1 2>/dev/null | LC_ALL=C tr '\\000' '\\377'; printf 'ต้น%sฉบับ\\n' '🌍'`
    const target = "ต้น🌍ฉบับ"
    await runtime.api("session.shell", session, { id: message, command })
    const stored = async () => decodeRecord(await runtime.api("session.snapshot", session))
    const history = await stored()
    const entry = decodeArray(decodeRecord)(history.messages).find(item => item.id === message)
    expect(entry?.exit).toBe(0)
    const output = decodeString(decodeRecord(entry?.output).output)
    expect(Buffer.byteLength(output)).toBeGreaterThan(2_097_152)
    expect(output.endsWith(target + "\n")).toBe(true)
    const targets = await blankTargets(runtime.debugPort)
    const page = await runtime.open()
    const observer = await observePhone(page, runtime, targets)
    try {
      await ready(page, runtime.url(session))
      await runtime.verifyTelemetryOff(page)
      const start = command + "\n\n**not Markdown**\n"
      const box = `[data-message-id="${message}"] .message-parts__text`
      const content = `${element(box)}?.textContent`
      const first = start + "�".repeat(Math.floor((49_152 - Buffer.byteLength(start)) / 3))
      const exact = async (value: string) => {
        await until(page, `Boolean(${content}) && !document.querySelector('.message-parts__actions button:disabled + button:disabled')`)
        expect(await page.evaluate(`${content} === ${JSON.stringify(value)}`)).toBe(true)
        expect(await page.evaluate(`${element(box)}.querySelector('strong,a,button,script') === null`)).toBe(true)
      }
      await exact(first)
      await click(page, "Next part")
      await until(page, `${content}?.startsWith('�') && !${named("Previous part")}?.disabled`)
      await exact("�".repeat(16384))
      const prior = observer.generation()
      await page.setOffline(true)
      try {
        await settled(() => Promise.resolve(observer.active().length === 0), () => "Offline kept a live subscription")
      } finally { await page.setOffline(false) }
      await settled(() => Promise.resolve(observer.generation() > prior && observer.selected(session) && observer.trace.some(item =>
        item.generation === observer.generation() && item.operation === "session.message")), () => "The reader did not revalidate its part on the new connection")
      await until(page, `navigator.onLine && ${element(editor)} && ${named("Previous part")}?.disabled === false`)
      await exact("�".repeat(16384))
      await click(page, "Previous part")
      await until(page, `${content}?.startsWith('printf')`)
      await exact(first)
      const match = element(`${box} mark`)
      const visible = async (parent: string, top: string) => {
        await until(page, `${match}?.textContent === ${JSON.stringify(target)}`)
        await idle(page)
        expect(await page.evaluate(`(() => {
          const rect = ${match}.getBoundingClientRect(), text = ${element(box)}.getBoundingClientRect(), root = ${element(parent)}.getBoundingClientRect()
          return rect.top >= Math.max(${top}, text.top, root.top) && rect.bottom <= Math.min(text.bottom, root.bottom) && rect.left >= root.left && rect.right <= root.right
        })()`)).toBe(true)
      }
      await click(page, "Run details")
      await click(page, "Find in conversation")
      await current(page, "find")
      await replace(page, 'input[aria-label="Find in conversation"]', target)
      await click(page, "Find")
      await visible(".phone__scroll", "0")
      await page.setViewport(1366, 900)
      await until(page, `!document.querySelector('.phone') && Boolean(document.querySelector('.transcript-navigation__controls button[aria-label="Find in conversation"]'))`)
      await page.setColorScheme("light")
      await page.setReducedMotion(true)
      await click(page, "Find in conversation")
      await replace(page, ".conversation-find__field", target)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await until(page, `document.querySelector('.conversation-find__status')?.textContent === 'Match shown.'`)
      await visible(".workspace__scroll", "document.querySelector('.conversation-find').getBoundingClientRect().bottom")
      expect(await page.evaluate(`document.activeElement === ${element(".conversation-find__field")}`)).toBe(true)
      expect((await stored()).watermark).toEqual(history.watermark)
      expect(observer.duplicates()).toEqual([])
    } finally { await observer.close().finally(() => page.close()) }
  } finally { await runtime.close() }
}, caseLimit)

test("phone Session: Activity names only the successful command and links to its exact recorded output", async () => {
  await workspace("Recorded command", async (page, id, api) => {
    const first = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    const second = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    const queued = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    const command = "printf 'first command'"
    await api("session.shell", id, { id: first, command })
    await api("session.shell", id, { id: second, command: "exit 7" })
    await api("session.prompt", id, { id: queued, text: "Wait for the next turn", delivery: "queue", resume: false })
    const stored = decodeRecord(await api("message.list", id)).data
    if (!Array.isArray(stored)) throw new Error("The command records could not be read")
    const entry = stored.map(decodeRecord).find(item => item.id === first)
    if (!entry || entry.exit !== 0 || entry.status !== "exited") throw new Error("The original command did not finish successfully")
    const shell = decodeString(entry.shellID)
    const address = (key: string) => `[data-message-id="${key}"]`
    await until(page, `Boolean(${element(address(queued))} && ${element(address(second))} && ${named("Activity", address(first))})`)
    expect(await page.evaluate(`Boolean(${named("Activity", address(second))} || ${named("Activity", address(queued))})`)).toBe(false)
    await tap(page, named("Activity", address(first)))
    const sheet = `dialog[open][aria-label="Completed steps"]`
    await until(page, `Boolean(${element(`${sheet} ${address(first)}[data-shell-id="${shell}"]`)})`)
    expect(await page.evaluate(`${element(sheet)}.innerText`)).toContain(command)
    expect(await page.evaluate(`${element(sheet)}.innerText`)).not.toContain("exit 7")
    await tap(page, named(`Inspect command ${command}`, sheet))
    await current(page, "tool")
    await until(page, `document.body.innerText.includes('first command')`)
    expect(await page.evaluate(`${element(`.phone__page ${address(first)} .pd-code pre`)}?.innerText`)).toBe("first command")
    await click(page, "Return to source")
    await current(page, "focus")
    await until(page, `Boolean(${element(address(first))})`)
    expect(decodeRecord(await api("message.list", id)).data).toEqual(stored)
  })
}, caseLimit)

test("phone Project: create with the chosen Master, attach and detach a member, remove only the association", async () => {
  const run = await startPhoneRuntime()
  try {
    const lead = await run.create("Project Lead")
    const member = await run.create("Project Member")
    const page = await run.open()
    try {
      await ready(page, run.url())
      await click(page, "Explore")
      await click(page, "Projects")
      await current(page, "projects")
      await click(page, "New project")
      const choose = async (name: string) => {
        const candidate = named(name, '[role="group"][aria-label="Eligible sessions"][aria-busy="false"]')
        await until(page, `Boolean(${named(name)})`)
        await idle(page)
        await until(page, `${candidate}?.matches(':disabled,[aria-disabled=true]') === false`)
        await tap(page, candidate)
      }
      await replace(page, 'input[aria-label="Project name"]', "Real target")
      await replace(page, 'textarea[aria-label="Outcome"]', "Preserve both conversations")
      await choose("Choose Project Lead")
      const projects = async () => decodeArray(decodeRecord)(await run.api("coordination.list"))
      expect(await projects()).toEqual([])
      await click(page, "Create project")
      await until(page, `!document.querySelector('.phone__page form[aria-busy="true"]')`)
      await current(page, "project")
      const selector = '.phone__page [data-project-id]'
      const projectID = await page.evaluate(`${element(selector)}.dataset.projectId`, decodeString)
      expect(await projects()).toMatchObject([{ id: projectID, name: "Real target", masterSessionID: lead, memberCount: 0 }])
      expect(await page.evaluate(`new URL(location.href).searchParams.get('group_id')`)).toBe(projectID)
      const group = async (read = "coordination.get") => {
        if (!run.env.HOME || run.env.HOME === process.env.HOME || !run.env.YCODING_DISABLE_AUTOUPDATE) throw new Error("An isolated runtime home is required")
        const child = Bun.spawn([run.cli, "api", read, "--param", `groupID=${projectID}`], {
          env: run.env, cwd: run.cwd, stdin: "ignore", stdout: "pipe", stderr: "ignore", timeout: 15_000,
        })
        const [code, body] = await Promise.all([child.exited, new Response(child.stdout).json()])
        expect(code).toBe(0)
        return decodeRecord(decodeRecord(body).data)
      }
      expect(await group()).toMatchObject({ name: "Real target", outcome: "Preserve both conversations", master: { sessionID: lead }, members: [] })
      await click(page, "Members")
      await click(page, "Add member")
      await choose("Choose Project Member")
      await click(page, "Attach session")
      await settled(async () => JSON.stringify((await group()).members).includes(member), () => "Member did not join the selected Project")
      await click(page, "Detach Project Member")
      await click(page, "Cancel")
      expect(JSON.stringify((await group()).members)).toContain(member)
      await click(page, "Detach Project Member")
      await click(page, "Detach member")
      await settled(async () => !JSON.stringify((await group()).members).includes(member), () => "Member did not leave the selected Project")
      await click(page, "Undo detach")
      await settled(async () => JSON.stringify((await group()).members).includes(member), () => "Undo did not restore membership")
      await click(page, "Detach Project Member")
      await click(page, "Detach member")
      await until(page, `Boolean(${named("Undo detach")})`)
      await click(page, "Back")
      await current(page, "project")
      await click(page, "Project settings")
      await replace(page, 'input[aria-label="Parallel work"]', "0")
      expect(await page.evaluate(`${named("Save changes")}.disabled`)).toBe(true)
      await replace(page, 'input[aria-label="Parallel work"]', "2")
      await replace(page, 'input[aria-label="Project name"]', "Revised target")
      await click(page, "Save changes")
      await settled(async () => (await group()).name === "Revised target", () => "Updated project did not reach the machine")
      expect(await group()).toMatchObject({ settings: { concurrency: 2 }, master: { sessionID: lead }, members: [] })
      await until(page, `${named("Remove project")}?.disabled === false`)
      const recipients = await group("coordination.recipients.get")
      await click(page, "Notifications")
      await until(page, `${named("Terminal on this machine")}?.disabled === false`)
      expect(await page.evaluate(`${named("Terminal on this machine")}.getAttribute('aria-checked')`)).toBe(String(recipients.machine))
      await click(page, "Terminal on this machine")
      await settled(async () => (await group("coordination.recipients.get")).machine === !recipients.machine, () => "The chosen Project still has its original recipient")
      expect(await group("coordination.recipients.get")).toMatchObject({ ...recipients, machine: !recipients.machine })
      await until(page, `${named("Terminal on this machine")}?.disabled === false`)
      await click(page, "Back")
      await current(page, "project")
      await click(page, "Project settings")
      await click(page, "Notifications")
      await until(page, `${named("Terminal on this machine")}?.getAttribute('aria-checked') === '${String(!recipients.machine)}'`)
      await click(page, "Remove project")
      await current(page, "remove")
      expect(await page.evaluate(`document.activeElement === ${named("Cancel")}`)).toBe(true)
      await click(page, "Cancel")
      expect((await group()).id).toBe(projectID)
      await click(page, "Remove project")
      await current(page, "remove")
      expect(await page.evaluate("document.body.innerText")).toContain("Revised target")
      await click(page, "Remove project")
      await until(page, `!document.querySelector('.phone__page button[aria-busy="true"]')`)
      await current(page, "projects")
      expect(JSON.stringify(await run.api("coordination.list"))).not.toContain(projectID)
      expect(await run.api("session.get", member)).toMatchObject({ id: member, title: "Project Member" })
      expect(await run.api("session.get", lead)).toMatchObject({ id: lead, title: "Project Lead" })
    } finally {
      await page.close()
    }
  } finally {
    await run.close()
  }
}, caseLimit)

test("phone Session: pending edits address one revision, cancel leaves it queued and withdrawal keeps the unsent draft", async () => {
  await workspace("Queued prompts", async (page, id, api) => {
    const local = "Keep this local text"
    await replace(page, editor, local)
    const first = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    const second = `msg_${crypto.randomUUID().replaceAll("-", "")}`
    for (const key of [first, second]) {
      await api("session.prompt", id, { id: key, text: "Same prompt", delivery: "queue", resume: false })
    }
    const list = async () => decodeArray(decodeRecord)(await api("session.pending.list", id))
    const before = await list()
    expect(before.map(item => item.id)).toEqual([first, second])
    const bubble = `[data-message-id="${second}"] [data-message-menu]`
    await until(page, `Boolean(${element(bubble)})`)
    await tap(page, element(bubble))
    await until(page, `Boolean(${named("Pending prompts", 'dialog[open][aria-label="Message actions"]')})`)
    expect(await page.evaluate(`${named("Pending prompts")}.closest('dialog')?.getAttribute('aria-label')`)).toBe("Message actions")
    await click(page, "Pending prompts")
    await current(page, "pending")
    const selected = `[data-pending-id="${second}"]`
    await until(page, `${named("Edit pending message", selected)}?.disabled === false`)
    expect(await page.evaluate(`Array.from(document.querySelectorAll('[data-pending-id]'), row=>row.dataset.pendingId)`)).toEqual([second])
    await tap(page, named("Edit pending message", selected))
    const changed = "Change only the second row"
    await replace(page, 'textarea[aria-label="Pending message"]', changed)
    await click(page, "Save edit")
    await settled(async () => decodeRecord((await list())[1]?.data).text === changed, () => "The second pending input was not edited")
    expect((await list())[0]).toEqual(before[0])
    await until(page, `${named("Withdraw", selected)}?.disabled === false`)
    await tap(page, named("Withdraw", selected))
    await click(page, "Cancel")
    expect((await list()).map(item => item.id)).toEqual([first, second])
    await tap(page, named("Withdraw", selected))
    await click(page, "Withdraw prompt")
    await settled(async () => (await list()).length === 1, () => "Withdraw did not reach the selected input")
    expect(await list()).toEqual([before[0]!])
    await click(page, "Back")
    await current(page, "focus")
    expect(await page.evaluate(`${element(editor)}.value`)).toBe(local)
  })
}, caseLimit)

test("phone Session: opening tools, choosing queue and editing a goal never starts work or generates a prompt", async () => {
  await workspace("Inspect without sending", async (page, id, api) => {
    const before = decodeRecord(await api("session.snapshot", id))
    const original = "Draft, not a goal"
    await replace(page, editor, original)
    await click(page, "Attach")
    await click(page, "More tools")
    await current(page, "more")
    for (const [label, key] of [["Generate prompt", "prompt"], ["Suggested reply", "suggest"], ["Side chat", "side"], ["Pending prompts", "pending"], ["Recover draft", "retry"]] as const) {
      await click(page, label)
      await current(page, key)
      await click(page, "Back")
      await current(page, "more")
    }
    await click(page, "Goal")
    await click(page, "Edit goal")
    await replace(page, 'textarea[aria-label="Goal"]', "Do not submit this objective")
    await click(page, "Back")
    await current(page, "goal")
    await click(page, "Back")
    await click(page, "Queue next message")
    await click(page, "Back")
    await current(page, "focus")
    expect(await page.evaluate(`${element(editor)}.value`)).toBe(original)
    expect(await page.evaluate(`Boolean(${named("Queue mode · Switch to Steer")})`)).toBe(true)
    await click(page, "Queue mode · Switch to Steer")
    expect(await api("session.pending.list", id)).toEqual([])
    const after = decodeRecord(await api("session.snapshot", id))
    expect(after.messages).toEqual(before.messages)
    expect(after.prediction).toEqual(before.prediction)
    expect(after.autonomy).toEqual(before.autonomy)
  })
}, caseLimit)
