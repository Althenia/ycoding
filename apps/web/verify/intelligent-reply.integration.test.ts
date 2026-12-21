import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeDictionary, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME")
const port = 4741
const url = `http://127.0.0.1:${port}/verify/remote.html`
const corpus = (name: string) => Bun.file(`${import.meta.dir}/../../schema/tests/fixtures/ui-v2/${name}.md`).text()
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>
beforeAll(async () => {
  server = Bun.spawn(["bunx", "--no-install", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore" })
  for (let i = 0; i < 100; i++) {
    if (await fetch(url).then(response => response.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

const el = (selector: string) => `document.querySelector(${JSON.stringify(selector)})`
const until = async (page: Page, expression: string, label = expression) => {
  const deadline = performance.now() + 20_000
  while (performance.now() < deadline) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}
const editor = el(".composer-resident:not([inert]) .composer__input")

const open = async (width = 1440, height = 900, view = "focus", extra = "") => {
  const page = await browser.openPage()
  await page.navigate(url)
  await page.evaluate(`localStorage.clear()`)
  await page.setViewport(width, height)
  await page.setReducedMotion(true)
  await page.navigate(`${url}?scenario=connected-evidence-${width >= 1000 ? 1440 : 390}&sessionView=${view}&theme=light${extra}`)
  await until(page, `!!${editor}`, "composer")
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: Date.now()} }], [], false)`)
  return page
}
const block = (id: string) => `[data-block="${id}"]`
const output = (id: string, node: string) => `${el(`${block(id)} [data-output="${node}"]`)}?.textContent`
const setNumber = (page: Page, selector: string, value: number) => page.evaluate(`(() => {
  const input = ${el(selector)}
  input.focus(); input.value = '${value}'
  input.dispatchEvent(new Event('change', { bubbles: true })); input.blur()
})()`)
const text = (selector: string) => `${el(selector)}?.textContent`
const read = (page: Page, selector: string) => page.evaluate(text(selector), decodeString)
const press = (page: Page, selector: string) => page.evaluate(`${el(selector)}.click()`)
const choose = (page: Page, selector: string) => page.evaluate(`(() => { const part = ${el(selector)}; if (part.getAttribute("aria-pressed") !== "true") part.click() })()`)
const completed = async (page: Page, name: string, id: string) => {
  const message = `{ id:'${id}', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(await corpus(name))} }], time:{ created: 9100, completed: 9200 } }`
  await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Can you break down a 50 mm lens in 3D and show me how aperture works?', time: {created: 9000} }, ${message}], [], false)`)
}
const typeDraft = (page: Page, value: string) => page.evaluate(`(() => { const input = ${editor}; input.focus(); document.execCommand('insertText', false, ${JSON.stringify(value)}) })()`)
const send = async (page: Page) => { await page.evaluate(`${editor}.focus()`); await page.pressKey("Enter", "Enter", 13, "\r") }

const reply = async (stop: number) => (await corpus("lens")).replace('"label":"Everyday","values":{"stop":4,', `"label":"Everyday","values":{"stop":${stop},`)
const replyBlock = `document.querySelector('[data-reply-source]')?.closest('[data-block]')`
const stored = (page: Page) => page.evaluate(`JSON.parse(localStorage.getItem('ycoding.remote.answer-state.v1') ?? '{}')`, decodeDictionary(decodeRecord)).then(raw => Object.entries(raw))
const scopeOf = (entries: Awaited<ReturnType<typeof stored>>, message: string) => entries.find(([scope]) => scope.split("/").map(decodeURIComponent).includes(message))?.[1]
const touchSource = async (page: Page) => {
  await completed(page, "lens", "msg_lens")
  await until(page, `Number(${el(`${block("lens")} canvas`)}?.dataset.triangles) > 0`, "lens scene")
  await choose(page, `${block("lens")} .scene-view__part[data-part="iris"]`)
  await setNumber(page, `${block("lens")} [data-input="stop"] input[type=number]`, 13)
  await press(page, `${block("lens")} [data-input="rays"] input`)
  await until(page, `${output("lens", "opening")}?.includes('6.3')`, "f/8 opening")
  await until(page, `JSON.stringify(localStorage.getItem('ycoding.remote.answer-state.v1')).includes('13')`, "source state stored")
}
const submitted = (page: Page) => page.evaluate(`window.requestLog.filter(entry => entry.operation === 'session.prompt').map(entry => entry.input)`, decodeArray(decodeRecord)).then(rows => rows.map(row => ({ id: decodeString(row["id"]), text: decodeString(row["text"]) })))
const sendWith = async (page: Page, replyText: string, draft: string) => {
  await page.evaluate(`scriptReply(${JSON.stringify(replyText)})`)
  await page.evaluate(`${editor}.focus(); ${editor}.textContent = ''`)
  await typeDraft(page, draft)
  await send(page)
}

const attach = async (page: Page, kinds: readonly ("part" | "scenario")[]) => {
  for (const kind of kinds) await page.evaluate(`${el(`${block("lens")} [data-ask="${kind}"]`)}.click()`)
  await until(page, `document.querySelectorAll('.composer__attachments [data-answer-chip]').length === ${kinds.length}`, "chips attached")
}

test("a typed reply that carries a full create becomes the new result, bound to the submitted prompt, keeping disclosed inputs and the earlier answer", async () => {
  const page = await open()
  try {
    await touchSource(page)
    await attach(page, ["part", "scenario"])
    await sendWith(page, await reply(7), "Show the opening a little wider")
    await until(page, `!!${replyBlock}`, "reply block bound to its source")
    const sent = await submitted(page)
    expect(sent).toHaveLength(1)
    expect(sent[0]?.text).toContain("block lens, revision 1")
    expect(await read(page, "[data-reply-source]")).toContain("Continues 50 mm ƒ/1.8 lens and aperture, revision 1")
    expect(await page.evaluate(`${replyBlock}.querySelector('[data-input="stop"] input[type=range]').value`)).toBe("7")
    expect(await page.evaluate(`${replyBlock}.querySelector('[data-input="rays"] input').checked`)).toBe(true)
    expect(await page.evaluate(`${replyBlock}.querySelector('.scene-view__part[data-part="iris"]').getAttribute('aria-pressed')`)).toBe("true")
    expect(await page.evaluate(`${replyBlock}.querySelector('[data-output="opening"]').textContent`, decodeString)).toContain("12.5")
    await until(page, `JSON.stringify(localStorage.getItem('ycoding.remote.answer-state.v1')).includes('msg_reply_')`, "reply state stored")
    const entries = await stored(page)
    expect(scopeOf(entries, "msg_lens")?.["values"]).toMatchObject({ stop: 13, rays: true })
    const carried = entries.find(([scope]) => !scope.includes("msg_lens"))?.[1]
    expect(carried?.["values"]).toEqual({ rays: true })
    expect(carried?.["selected"]).toBe("iris")
  } finally { await page.close() }
}, 120_000)

test("a part chip alone discloses only the selected part, so a reply carries no input values", async () => {
  const page = await open()
  try {
    await touchSource(page)
    await attach(page, ["part"])
    await sendWith(page, await reply(7), "Show the opening a little wider")
    await until(page, `!!${replyBlock}`, "reply block bound to its source")
    expect(await page.evaluate(`${replyBlock}.querySelector('[data-input="rays"] input').checked`)).toBe(false)
    expect(await page.evaluate(`${replyBlock}.querySelector('.scene-view__part[data-part="iris"]').getAttribute('aria-pressed')`)).toBe("true")
  } finally { await page.close() }
}, 120_000)

test("repeating the identical text without a chip inherits nothing, whatever an earlier prompt disclosed", async () => {
  const page = await open()
  try {
    await touchSource(page)
    await attach(page, ["scenario"])
    await sendWith(page, await reply(7), "Set the lens to f/4")
    await until(page, `!!${replyBlock}`, "first reply bound")
    await sendWith(page, await reply(7), "Set the lens to f/4")
    await until(page, `document.querySelectorAll('[data-block="lens"]').length === 3`, "second reply shown")
    expect(await page.evaluate(`document.querySelectorAll('[data-reply-source]').length`)).toBe(1)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-block="lens"] [data-input="rays"] input')].at(-1).checked`)).toBe(false)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-block="lens"] [data-output="opening"]')].at(-1).textContent`, decodeString)).toContain("12.5")
    const sent = await submitted(page)
    expect(sent).toHaveLength(2)
    expect(sent[0]?.text).toContain("From the interactive answer")
    expect(sent[1]?.text).toBe("Set the lens to f/4")
  } finally { await page.close() }
}, 120_000)

test("a typed reply without a submitted chip inherits nothing from an earlier answer, whatever the prompt says", async () => {
  const page = await open()
  try {
    await touchSource(page)
    await sendWith(page, await reply(7), "Set the lens to f/4 and keep my rays")
    await until(page, `[...document.querySelectorAll('[data-block="lens"] [data-output="opening"]')].at(-1)?.textContent.includes('12.5')`, "reply result shown")
    expect(await page.evaluate(`!!document.querySelector('[data-reply-source]')`)).toBe(false)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-block="lens"] [data-input="rays"] input')].at(-1).checked`)).toBe(false)
    expect(scopeOf(await stored(page), "msg_lens")?.["values"]).toMatchObject({ stop: 13, rays: true })
  } finally { await page.close() }
}, 120_000)

test("a queued answer loses its source before dispatch and stays held without a prompt request", async () => {
  const page = await open()
  try {
    await touchSource(page)
    await attach(page, ["part"])
    await typeDraft(page, "Keep this question")
    const submit = el(".composer-resident:not([inert]) .mini-composer__send:not(:disabled)")
    await until(page, `!!${submit}`, "send enabled while source is current")
    await page.evaluate(`${submit}.click(); window.remoteComposerState('prediction')`)
    await until(page, `${text(".composer__held-preview")}?.includes('Keep this question') === true`, "stale question held")
    expect(await submitted(page)).toEqual([])
    expect(await read(page, ".composer__held-switch [role=status]")).toContain("Recorded evidence changed")
  } finally { await page.close() }
}, 120_000)

test("a chip attached while the prompt is unacknowledged survives its acceptance and is not bound to it", async () => {
  const page = await open(1440, 900, "focus", "&promptOutcome=hold")
  try {
    await touchSource(page)
    await choose(page, `${block("lens")} .scene-view__part[data-part="focus-ring"]`)
    await attach(page, ["scenario"])
    await sendWith(page, await reply(7), "First question")
    await until(page, `window.remoteOperationReport().operations['session.prompt'] === 1`, "prompt waiting for acknowledgement")
    await attach(page, ["part"])
    await typeDraft(page, "Second draft")
    await page.evaluate(`window.remoteReleasePrompt('ok')`)
    await until(page, `!!${replyBlock}`, "reply bound after acknowledgement")
    expect(await page.evaluate(`document.querySelectorAll('.composer__attachments [data-answer-chip="part"]').length`)).toBe(1)
    expect(await page.evaluate(`document.querySelectorAll('.composer__attachments [data-answer-chip="scenario"]').length`)).toBe(0)
    expect(await page.evaluate(`${editor}.value ?? ${editor}.textContent`)).toContain("Second draft")
    expect(await page.evaluate(`${replyBlock}.querySelector('.scene-view__part[data-part="iris"]').getAttribute('aria-pressed')`)).toBe("true")
    expect(await page.evaluate(`${replyBlock}.querySelector('.scene-view__part[data-part="focus-ring"]').getAttribute('aria-pressed')`)).toBe("false")
  } finally { await page.close() }
}, 120_000)

test("after a reload the carried inputs stay stored and nothing is bound or seeded again", async () => {
  const page = await open()
  try {
    await touchSource(page)
    await attach(page, ["scenario"])
    await sendWith(page, await reply(7), "Show the opening a little wider")
    await until(page, `!!${replyBlock}`, "reply block bound")
    await until(page, `JSON.stringify(localStorage.getItem('ycoding.remote.answer-state.v1')).includes('msg_reply_')`, "reply state stored")
    const sent = (await submitted(page))[0]!
    const before = await stored(page)
    await page.navigate(`${url}?scenario=connected-evidence-1440&sessionView=focus&theme=light`)
    await until(page, `!!${editor}`, "reloaded composer")
    await page.evaluate(`responseSnapshot([{ id:'msg_ask', type:'user', text:'Show me how it works.', time: {created: 9000} }, { id:'msg_lens', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(await corpus("lens"))} }], time:{ created: 9100, completed: 9200 } }, { id:${JSON.stringify(sent.id)}, type:'user', text:${JSON.stringify(sent.text)}, time:{ created: 9300 } }, { id:'msg_reply_again', type:'assistant', agent:'YCoding', model:{ id:'illustration', providerID:'synthetic' }, content:[{ type:'text', text:${JSON.stringify(await reply(7))} }], time:{ created: 9400, completed: 9500 } }], [], false)`)
    await until(page, `document.querySelectorAll('[data-block="lens"]').length === 2`, "both answers after reload")
    expect(await page.evaluate(`document.querySelectorAll('[data-reply-source]').length`)).toBe(0)
    expect(await page.evaluate(`[...document.querySelectorAll('[data-block="lens"] [data-input="rays"] input')].at(-1).checked`)).toBe(false)
    expect(await stored(page)).toEqual(before)
  } finally { await page.close() }
}, 120_000)

test("a reply that only patches an earlier message's block is rejected and the earlier answer is unchanged", async () => {
  const page = await open()
  try {
    await touchSource(page)
    await attach(page, ["part"])
    await sendWith(page, 'Moving it.\n\n```ycoding-ui\n{"v":2,"op":"patch","id":"lens","base":1,"title":"Patched elsewhere"}\n```\n', "Change the title")
    await until(page, `!!document.querySelector('.evidence-caution')`, "patch rejected as a reference")
    expect(await page.evaluate(`[...document.querySelectorAll('[data-block]')].some(entry => entry.textContent.includes('Patched elsewhere'))`)).toBe(false)
    expect(await page.evaluate(`!!document.querySelector('[data-reply-source]')`)).toBe(false)
    expect(scopeOf(await stored(page), "msg_lens")?.["values"]).toMatchObject({ stop: 13, rays: true })
  } finally { await page.close() }
}, 120_000)
