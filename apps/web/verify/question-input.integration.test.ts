import { afterAll, beforeAll, expect, test } from "bun:test"
import type { ViteDevServer } from "vite"
import { Server } from "node:http"
import { launchBrowser } from "./cdp"

const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chrome executable.")
const captureDirectory = process.env.YCODING_WEB_CAPTURE_DIR
let server: ViteDevServer
let listener: Server
let browser: Awaited<ReturnType<typeof launchBrowser>>
let origin: string
beforeAll(async () => {
  process.env.YCODING_WEB_VERIFY = "1"
  const { createServer } = await import("vite")
  server = await createServer({ root: import.meta.dir.replace(/\/verify$/, ""), cacheDir: new URL("../../../.cache/tmp/web-reading/vite-question-input", import.meta.url).pathname, server: { middlewareMode: true, hmr: false, ws: false } })
  listener = new Server(server.middlewares)
  await new Promise<void>((resolve, reject) => { listener.once("error", reject); listener.listen(0, "127.0.0.1", resolve) })
  const address = listener.address()
  if (!address || typeof address === "string") throw new Error("Missing ephemeral Vite address")
  origin = `http://127.0.0.1:${address.port}`
  browser = await launchBrowser(executable, 1440, 900)
})
afterAll(async () => { await browser?.close(); await server?.close(); if (listener) await new Promise<void>((resolve, reject) => listener.close((error) => error ? reject(error) : resolve())) })
type Page = Awaited<ReturnType<typeof launchBrowser>> extends { openPage(): Promise<infer P> } ? P : never

const controls = `(() => {
  const form = document.querySelector('#pending-requests form')
  if (!form) return 'no-form'
  if (form.closest('[inert]')) return 'inert'
  const fields = [...form.querySelectorAll('input:not([type=hidden]),textarea')]
  if (fields.length === 0) return 'no-input'
  return fields.every(field => !field.disabled && !field.closest('fieldset:disabled')) ? 'ready' : 'disabled'
})()`
const reconnect = `[...document.querySelectorAll('.fixture__controls button')].find(button=>button.textContent.includes('reconnect')).click()`
const formReads = `window.requestLog.filter(row=>row.operation==='session.form.list').length`
const formReplies = `window.requestLog.filter(row=>row.operation==='session.form.reply').map(row=>row.input)`

async function wait(page: Page, expression: string, attempts = 400) {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (await page.evaluate(expression)) return
    await page.evaluate(`new Promise(resolve=>setTimeout(resolve,25))`)
  }
  throw new Error(`Answer controls did not settle; observed ${await page.evaluate(controls)}, pending-Form reads ${await page.evaluate(formReads)}`)
}
async function open(query: string) {
  const page = await browser.openPage()
  await page.navigate(`${origin}/verify/remote.html?view=chat&questionFlow=1${query}`)
  await wait(page, `!!document.querySelector('.conversation-breadcrumb, .composer__input')`)
  return page
}
async function capture(page: Page, name: string) {
  if (!captureDirectory) return
  await page.evaluate(`document.querySelector('#pending-requests form')?.scrollIntoView({block:'center'})`)
  await page.evaluate(`new Promise(resolve=>setTimeout(resolve,300))`)
  await Bun.write(`${captureDirectory}/${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}

for (const kind of ["request-limit", "in-flight-limit", "failed", "unknown"] as const) {
  test(`a Question whose first pending-Form read ends ${kind} presents its answer input and settles once`, async () => {
    const page = await open(`&formListFaults=1&formListFault=${kind}`)
    try {
      await wait(page, `${controls}==='ready'`)
      expect(await page.evaluate(formReads)).toBe(2)
      await capture(page, `question-recovered-${kind}`)
      await page.evaluate(`(() => { const form=document.querySelector('#pending-requests form'); form.querySelector('.question__option input').click(); form.requestSubmit(); form.requestSubmit() })()`)
      await wait(page, `!document.querySelector('#pending-requests form')`)
      expect(await page.evaluate(formReplies)).toEqual([{ formID: "frm_fixture", answer: { q0: "Active only" } }])
    } finally { await page.close() }
  }, 60_000)
}

test("a Form list the connector does not support is read once and leaves no answer input", async () => {
  const page = await open(`&formListFaults=1&formListFault=unsupported`)
  try {
    await page.evaluate(`new Promise(resolve=>setTimeout(resolve,2500))`)
    expect(await page.evaluate(controls)).toBe("no-form")
    expect(await page.evaluate(formReads)).toBe(1)
  } finally { await page.close() }
}, 60_000)

test("a Question raised while the connection was down appears after reconnect when the first read fails", async () => {
  const page = await open(`&questionHidden=1`)
  try {
    expect(await page.evaluate(controls)).toBe("no-form")
    await page.evaluate(`window.remoteRevealQuestion(); window.remoteFormListFault(1)`)
    await page.evaluate(reconnect)
    await wait(page, `${controls}==='ready'`)
    expect(await page.evaluate(formReads)).toBe(3)
  } finally { await page.close() }
}, 60_000)

test("a free-text Question with no options presents one enabled input and sends the typed answer once", async () => {
  const page = await open(`&questionFreeText=1`)
  try {
    await wait(page, `${controls}==='ready'`)
    expect(await page.evaluate(`document.querySelectorAll('#pending-requests form input[type=text],#pending-requests form textarea').length`)).toBe(1)
    await capture(page, "question-free-text")
    await page.evaluate(`(() => { const form=document.querySelector('#pending-requests form'), field=form.querySelector('input[type=text],textarea'); field.value='Keep existing behavior'; field.dispatchEvent(new Event('input',{bubbles:true})); form.requestSubmit(); form.requestSubmit() })()`)
    await wait(page, `!document.querySelector('#pending-requests form')`)
    expect(await page.evaluate(formReplies)).toEqual([{ formID: "frm_fixture", answer: { q0: "Keep existing behavior" } }])
  } finally { await page.close() }
}, 60_000)

async function refresh(page: Page, url: string) {
  await page.evaluate(`window.beforeRefresh=true`)
  await page.navigate(url)
  await wait(page, `window.beforeRefresh===undefined && !!window.requestLog && document.readyState==='complete'`)
}

for (const [name, query] of [["a pending Question", ""], ["a pending Question whose first read after the refresh fails", "&formListFaults=1"]] as const) {
  test(`${name} rerenders the same answer input after a browser refresh and settles once`, async () => {
    const page = await open(query)
    try {
      await wait(page, `${controls}==='ready'`)
      const before = await page.evaluate(`document.querySelector('#pending-requests form input[type=radio]').name`)
      await page.evaluate(`document.querySelector('#pending-requests form .question__option input').click()`)
      await refresh(page, `${origin}/verify/remote.html?view=chat&questionFlow=1${query}`)
      await wait(page, `${controls}==='ready'`)
      expect(await page.evaluate(`document.querySelector('#pending-requests form input[type=radio]').name`)).toBe(before)
      expect(await page.evaluate(`document.querySelectorAll('#pending-requests form').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelectorAll('#pending-requests form .question__option input:checked').length`)).toBe(0)
      await capture(page, `question-refreshed${query === "" ? "" : "-after-failed-read"}`)
      await page.evaluate(`(() => { const form=document.querySelector('#pending-requests form'); form.querySelectorAll('.question__option input')[1].click(); form.requestSubmit(); form.requestSubmit() })()`)
      await wait(page, `!document.querySelector('#pending-requests form')`)
      expect(await page.evaluate(formReplies)).toEqual([{ formID: "frm_fixture", answer: { q0: "All advertised" } }])
    } finally { await page.close() }
  }, 60_000)
}

test("a cancelled Question is never editable or answerable afterwards", async () => {
  const page = await open(``)
  try {
    await wait(page, `${controls}==='ready'`)
    await page.evaluate(`window.staleQuestion=document.querySelector('#pending-requests form'); window.remoteCancelQuestion()`)
    await wait(page, `${controls}!=='ready'`)
    await page.evaluate(`(() => { const form=window.staleQuestion; form.querySelector('.question__option input')?.click(); form.requestSubmit() })()`)
    await wait(page, `!document.querySelector('#pending-requests form')`)
    expect(await page.evaluate(formReplies)).toEqual([])
  } finally { await page.close() }
}, 60_000)
