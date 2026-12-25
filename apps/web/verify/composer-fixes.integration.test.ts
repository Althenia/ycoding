import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { join } from "node:path"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString, type Page } from "./cdp"

const port = 4593
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
const origin = `http://127.0.0.1:${port}`
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

const png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="
const longText = "The quick brown fox jumps over the lazy dog while the composer keeps its exact height. ".repeat(3)

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: import.meta.dir.replace(/\/verify$/, ""), env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let index = 0; index < 100 && !(await ready()); index++) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start")
  browser = await launchBrowser(browserPath, 1440, 900)
}, 240_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited })

async function ready() { return fetch(`${origin}/verify/remote.html`).then((response) => response.ok, () => false) }
async function wait(page: Page, expression: string) {
  for (let count = 0; count < 1200; count++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(50)
  }
  throw new Error(`Condition did not settle: ${expression}`)
}
const point = async (page: Page, selector: string) => decodeRecord(await page.evaluate(`(() => { const r = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 } })()`))
async function click(page: Page, selector: string) {
  const at = await point(page, selector)
  const x = decodeNumber(at["x"])
  const y = decodeNumber(at["y"])
  await page.mouse("mouseMoved", x, y)
  await page.mouse("mousePressed", x, y)
  await page.mouse("mouseReleased", x, y)
}
async function type(page: Page, text: string) {
  for (const character of text) await page.pressKey(character, "Key", character.charCodeAt(0), character)
}
for (const landing of [true, false]) test(`${landing ? "landing" : "Session"} file drops show a removable tray above the card and suggestions match its width`, async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(shell(landing ? "&noSelection=1" : ""))
    const owner = landing ? ".route-panel:not([inert]) .new-session-composer" : ".composer-resident:not([inert])"
    const field = `${owner} .composer__input`
    await wait(page, `document.querySelector('${field}:not(:disabled)')?.offsetWidth > 0`)
    await click(page, field)
    await type(page, "draft")
    const drop = (itemsOnly: boolean) => page.evaluate(`(() => {
      const input = document.querySelector('${field}')
      const data = new DataTransfer()
      data.items.add(new File([Uint8Array.from(atob('${png}'), c => c.charCodeAt(0))], 'drop.png', { type: 'image/png' }))
      if (${itemsOnly}) Object.defineProperty(data, 'files', { value: [] })
      return ['dragover','drop'].map(type => !input.dispatchEvent(new DragEvent(type, { bubbles:true, cancelable:true, dataTransfer:data })))
    })()`)
    for (const itemsOnly of [false, true]) {
      expect(await drop(itemsOnly)).toEqual([true, true])
      await wait(page, `document.querySelector('${owner} .composer__attachments img')?.naturalWidth > 0`)
      expect(await page.evaluate(`(() => {
        const form = document.querySelector('${field}').form
        const tray = form.querySelector('.composer__attachments')
        return tray.getBoundingClientRect().bottom <= form.querySelector('.composer__body').getBoundingClientRect().top
      })()`)).toBe(true)
      await click(page, `${owner} button[aria-label="Remove drop.png"]`)
      expect(await page.evaluate(`document.querySelector('${owner} .composer__attachments')`)).toBeNull()
    }
    expect(await page.evaluate(`document.querySelector('${field}').value`)).toBe("draft")
    expect(await page.evaluate(`window.remoteMutationReport().some(item => ['session.prompt','session.create'].includes(item.operation))`)).toBe(false)
    await page.evaluate(`(() => { const input = document.querySelector('${field}'); input.focus(); input.value = '/'; input.dispatchEvent(new Event('input', {bubbles:true})) })()`)
    await wait(page, `document.querySelector('${owner} .mini-composer__suggestions') !== null`)
    await page.evaluate(`Promise.all(document.querySelector('${owner} .mini-composer__suggestions').getAnimations().map(animation => animation.finished))`)
    for (const width of [1440, 390]) {
      await page.setViewport(width, 844)
      expect(await page.evaluate(`(() => {
        const form = document.querySelector('${field}').form
        const card = form.querySelector('.composer__body').getBoundingClientRect()
        const panel = form.querySelector('.mini-composer__suggestions').getBoundingClientRect()
        return Math.abs(card.left - panel.left) < 1 && Math.abs(card.right - panel.right) < 1
      })()`)).toBe(true)
    }
  } finally { await page.close() }
}, 240_000)

test("expanded Session and landing capsules route paste to their own selection and attachment tray", async () => {
  const page = await browser!.openPage()
  try {
    for (const landing of [false, true]) {
      await page.navigate(shell(landing ? "&noSelection=1" : ""))
      const owner = landing ? ".route-panel:not([inert]) .new-session-composer" : ".composer-resident:not([inert])"
      await wait(page, `document.querySelector('${owner} .composer__input:not(:disabled)')?.offsetWidth > 0`)
      if (!landing) {
        expect(await page.evaluate(`(() => {
          const toggle = document.querySelector('${owner} .composer__dock-toggle')
          const field = document.querySelector('${owner} .composer__input')
          toggle.click()
          const data = new DataTransfer()
          data.setData('text/plain', 'hidden')
          const ignored = toggle.dispatchEvent(new ClipboardEvent('paste', {bubbles:true, cancelable:true, clipboardData:data}))
          toggle.click()
          return ignored && field.value === ''
        })()`)).toBe(true)
        await wait(page, `document.activeElement === document.querySelector('${owner} .composer__input')`)
      }
      expect(await page.evaluate(`(() => {
        const field = document.querySelector('${owner} .composer__input')
        const wrap = field.closest('.mini-composer__input-wrap')
        field.value = 'keep OLD end'
        field.dispatchEvent(new Event('input', { bubbles: true }))
        field.setSelectionRange(5, 8)
        field.blur()
        wrap.click()
        const focused = document.activeElement === field
        const data = new DataTransfer()
        data.setData('text/plain', 'first\\nsecond')
        const paste = target => target.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData: data }))
        const native = paste(field)
        const redirected = !paste(wrap)
        const other = document.createElement('textarea')
        wrap.append(other)
        const untouched = paste(other)
        other.remove()
        return { focused, native, redirected, untouched, text: field.value, cursor: field.selectionStart }
      })()`)).toEqual({ focused: true, native: true, redirected: true, untouched: true, text: "keep first\nsecond end", cursor: 17 })
      await page.evaluate(`(() => {
        const field = document.querySelector('${owner} .composer__input')
        const data = new DataTransfer()
        data.items.add(new File([Uint8Array.from(atob('${png}'), c => c.charCodeAt(0))], 'screen.png', {type:'image/png'}))
        data.items.add(new File(['text'], 'notes.txt', {type:'text/plain'}))
        Object.defineProperty(data, 'files', { value: [] })
        field.closest('.composer__body').dispatchEvent(new ClipboardEvent('paste', {bubbles:true, cancelable:true, clipboardData:data}))
        document.execCommand('insertText', false, '!')
      })()`)
      await wait(page, `document.querySelectorAll('${owner} .composer__attachment').length === 2`)
      expect(await page.evaluate(`document.querySelector('${owner} .composer__input').value`)).toBe("keep first\nsecond! end")
      expect(await page.evaluate(`(() => {
        const field = document.querySelector('${owner} .composer__input')
        field.setSelectionRange(5, 17)
        const data = new DataTransfer()
        data.setData('text/plain', 'new')
        document.body.dispatchEvent(new ClipboardEvent('paste', {bubbles:true, cancelable:true, clipboardData:data}))
        return field.value
      })()`)).toBe("keep new! end")
      expect(await page.evaluate(`(() => {
        const field = document.querySelector('${owner} .composer__input')
        const data = new DataTransfer()
        Object.defineProperty(data, 'items', { value: [{kind:'file', getAsFile: () => null}] })
        field.dispatchEvent(new ClipboardEvent('paste', {bubbles:true, cancelable:true, clipboardData:data}))
        const form = field.form
        return { draft: field.value, count: form.querySelectorAll('.composer__attachment').length, error: form.querySelector('.composer__attachment-error')?.textContent }
      })()`)).toEqual({ draft: "keep new! end", count: 2, error: "Could not read the clipboard files. Try Attach files instead." })
    }
  } finally { await page.close() }
}, 240_000)

const accentDominant = (color: string) => {
  const [red, green, blue] = (color.match(/[\d.]+/g) ?? []).slice(0, 3).map(Number)
  return green! > red! && green! > blue!
}
const openSessionsSheet = async (page: Page) => {
  await wait(page, `document.querySelector('.top-bar__switcher') !== null`)
  await click(page, ".top-bar__switcher")
  await wait(page, `document.querySelector('.overlay--sessions-sheet .destinations__item') !== null`)
}
const luminance = (color: string) => {
  const [red, green, blue] = (color.match(/[\d.]+/g) ?? []).slice(0, 3).map((value) => Number(value) / 255).map((value) => value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4)
  return 0.2126 * red! + 0.7152 * green! + 0.0722 * blue!
}
const contrast = (first: string, second: string) => {
  const [high, low] = [luminance(first), luminance(second)].sort((left, right) => right - left)
  return (high! + 0.05) / (low! + 0.05)
}
const composerFixture = (query = "") => `${origin}/verify/composer-fixture.html${query}`
const shell = (query = "") => `${origin}/verify/remote.html?view=chat&team=two&acceptedPreview=1${query}`
const captureActions = async (page: Page, name: string) => {
  const output = process.env.YCODING_MESSAGE_ACTION_CAPTURE_DIR
  if (output) await Bun.write(join(output, name + ".png"), Buffer.from(await page.screenshot(), "base64"))
}
const attachPng = (name: string, type: string, via: "paste" | "input") => `(() => {
  const bytes = Uint8Array.from(atob(${JSON.stringify(png)}), (character) => character.charCodeAt(0))
  const data = new DataTransfer()
  data.items.add(new File([bytes], ${JSON.stringify(name)}, { type: ${JSON.stringify(type)} }))
  if (${JSON.stringify(via)} === "paste") document.querySelector('.mini-composer__mount .composer__input').dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }))
  else { const input = document.querySelector('.mini-composer__mount .composer__file-input'); input.files = data.files; input.dispatchEvent(new Event("change", { bubbles: true })) }
})()`

describe("composer", () => {
  test("composer toolbar fits one row and keeps its draft and keyboard actions when controls overflow", async () => {
    const page = await browser!.openPage()
    const scope = `.composer-resident:not([inert])`
    const field = `document.querySelector('${scope} textarea')`
    const toggle = `document.querySelector('${scope} button[aria-label="More composer controls"]')`
    const checkRows = async () => {
      expect(await page.evaluate(`(() => {
        const bar = document.querySelector('${scope} .composer__controls .composer-toolbar__items')
        const bounds = bar.getBoundingClientRect()
        const buttons = [...bar.querySelectorAll('button')].filter(e => e.checkVisibility() && !e.closest('[inert]'))
        return buttons.length >= 3 && buttons.every(button => {
          const rect = button.getBoundingClientRect()
          return Math.abs(rect.top + rect.height / 2 - bounds.top - bounds.height / 2) < 1 && rect.left >= bounds.left && rect.right <= bounds.right + 1
        })
      })()`), "footer controls fit one row").toBe(true)
      expect(await page.evaluate(`(() => {
        const actions = document.querySelector('${scope} .composer__body .composer__actions')
        const send = actions.querySelector('.mini-composer__send')
        const rect = send.getBoundingClientRect(), bounds = actions.getBoundingClientRect(), card = actions.closest('.composer__body').getBoundingClientRect()
        return bounds.left >= card.left && bounds.right <= card.right && bounds.bottom <= card.bottom && bounds.top >= card.top &&
          Math.abs(rect.right - bounds.right) < 1 && Math.abs(rect.top + rect.height / 2 - bounds.top - bounds.height / 2) < 1 &&
          document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2)?.closest('button') === send
      })()`), "Send is reachable at the end of the draft actions").toBe(true)
    }
    try {
      await page.setViewport(1440, 900)
      await page.navigate(shell())
      await wait(page, `${field} && !${field}.disabled`)
      await click(page, `${scope} textarea`)
      await type(page, "Synthetic toolbar draft")
      await page.evaluate(`${field}.setSelectionRange(2, 7); window.toolbarField = ${field}`)
      await checkRows()
      await page.setCoarsePointer(true)
      await page.setViewport(390, 844)
      await wait(page, `${toggle}?.checkVisibility()`)
      await checkRows()
      expect(await page.evaluate(`${field} === window.toolbarField && ${field}.selectionStart === 2 && ${field}.selectionEnd === 7 && document.activeElement === ${field}`)).toBe(true)
      await page.evaluate(`${toggle}.focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `${toggle}.getAttribute('aria-expanded') === 'true'`)
      expect(await page.evaluate(`(() => { const t = ${toggle}, p = document.getElementById(t.getAttribute('aria-controls')), r = p.getBoundingClientRect(), b = t.getBoundingClientRect(); return t.getAttribute('aria-haspopup') === 'dialog' && p.contains(document.activeElement) && b.width >= 44 && b.height >= 44 && r.top >= 0 && r.left >= 0 && r.right <= innerWidth && r.bottom <= b.top; })()`)).toBe(true)
      const first = await page.evaluate(`document.activeElement.textContent`)
      await page.pressKey("ArrowDown", "ArrowDown", 40)
      expect(await page.evaluate(`document.activeElement.textContent`)).not.toEqual(first)
      await page.pressKey("Tab", "Tab", 9)
      expect(await page.evaluate(`document.activeElement.matches('.session-status__goal-trigger') && document.getElementById(${toggle}.getAttribute('aria-controls')).contains(document.activeElement)`)).toBe(true)
      await page.pressKey("Tab", "Tab", 9, undefined, 8)
      expect(await page.evaluate(`document.activeElement.matches('.session-status__execution-trigger')`)).toBe(true)
      await wait(page, `document.querySelector('[role="tooltip"]') !== null`)
      await page.pressEscape()
      await wait(page, `document.querySelector('[role="tooltip"]') === null`)
      expect(await page.evaluate(`document.activeElement !== ${toggle} && ${toggle}.getAttribute('aria-expanded') === 'true' && document.getElementById(${toggle}.getAttribute('aria-controls')).contains(document.activeElement)`)).toBe(true)
      await page.pressEscape()
      expect(await page.evaluate(`document.activeElement === ${toggle} && ${toggle}.getAttribute('aria-expanded') === 'false'`)).toBe(true)
      await page.setCoarsePointer(false)
      await page.setViewport(1440, 900)
      await wait(page, `!${toggle}.checkVisibility()`)
      await checkRows()
      expect(await page.evaluate(`${field} === window.toolbarField && ${field}.value === 'Synthetic toolbar draft' && ${field}.selectionStart === 2 && ${field}.selectionEnd === 7`)).toBe(true)
    } finally { await page.close() }
  }, 240_000)

  test("typing and pasting long text never changes the composer height, wraps or reflows the transcript", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(shell())
      await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
      await click(page, ".composer-resident .composer__input")
      await page.evaluate(`(() => {
        const input = document.querySelector('.composer-resident .composer__input'), main = document.querySelector('.workspace__main'), row = document.querySelector('.composer-resident .composer')
        window.__frames = []; window.__reserveEvents = 0
        window.addEventListener('ycoding:composer-reserve', () => window.__reserveEvents++)
        const tick = () => { window.__frames.push([input.getBoundingClientRect().height, row.getBoundingClientRect().height, row.getBoundingClientRect().top, getComputedStyle(main).getPropertyValue('--yc-composer-reserve')]); requestAnimationFrame(tick) }
        tick()
      })()`)
      await type(page, longText)
      const typedGrowth = decodeNumber(await page.evaluate(`(() => { const input = document.querySelector('.composer-resident .composer__input'); return input.scrollHeight - input.clientHeight })()`))
      await page.evaluate(`document.execCommand('insertText', false, ${JSON.stringify("pasted line one\npasted line two\npasted line three\npasted line four")})`)
      await Bun.sleep(300)
      const state = decodeRecord(await page.evaluate(`(() => {
        const input = document.querySelector('.composer-resident .composer__input'), style = getComputedStyle(input)
        const distinct = (index) => [...new Set(window.__frames.map((frame) => frame[index]))]
        return { inputHeights: distinct(0), composerHeights: distinct(1), tops: distinct(2).map(Math.round), reserves: distinct(3), reserveEvents: window.__reserveEvents, length: input.value.length, whiteSpace: style.whiteSpace, fieldSizing: style.fieldSizing, resize: style.resize, scrollGrowth: input.scrollHeight - input.clientHeight, frames: window.__frames.length }
      })()`))
      expect(decodeNumber(state["length"])).toBeGreaterThan(200)
      const heights = decodeArray(decodeNumber)(state["inputHeights"])
      expect(heights.every((height) => height <= 104.5)).toBe(true)
      expect(decodeString(state["whiteSpace"])).toBe("pre-wrap")
      expect(decodeString(state["fieldSizing"])).toBe("content")
      expect(decodeString(state["resize"])).toBe("none")
      expect(decodeNumber(state["scrollGrowth"])).toBeGreaterThan(0)
      expect(typedGrowth).toBeGreaterThanOrEqual(0)
      expect(decodeNumber(state["frames"])).toBeGreaterThan(10)
    } finally { await page.close() }
  }, 240_000)

  test("the composer sits at the viewport bottom inset with no status strip, no status text and no bottom status bar", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(shell())
      await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
      const state = decodeRecord(await page.evaluate(`(() => {
        const composer = document.querySelector('.composer-resident .composer'), dock = composer.querySelector('.composer__dock'), app = document.querySelector('.app')
        return { gap: innerHeight - composer.querySelector('.composer__row').getBoundingClientRect().bottom, inset: parseFloat(getComputedStyle(composer).paddingBottom), dockHeight: dock ? dock.getBoundingClientRect().height : 0, statusBar: document.querySelector('.status-bar, [data-item="connection"], [data-item="running"]') !== null, bodyHasBar: /Shared backend|Hide list/.test(document.body.innerText), text: composer.innerText, appBottom: app.getBoundingClientRect().bottom, rows: getComputedStyle(app).gridTemplateRows.split(' ').length }
      })()`))
      expect(Math.abs(decodeNumber(state["gap"]) - decodeNumber(state["inset"]))).toBeLessThanOrEqual(1)
      expect(decodeNumber(state["dockHeight"])).toBe(0)
      expect(decodeBoolean(state["statusBar"])).toBe(false)
      expect(decodeBoolean(state["bodyHasBar"])).toBe(false)
      expect(decodeString(state["text"])).not.toMatch(/Sending…|Working/)
      expect(decodeNumber(state["appBottom"])).toBeLessThanOrEqual(900)
      expect(decodeNumber(state["rows"])).toBe(2)
    } finally { await page.close() }
  }, 240_000)

  test("a disabled sending composer keeps the same field styling and composer height", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(composerFixture())
      await wait(page, `document.querySelector('.mini-composer__mount .composer__input') !== null && typeof window.composerPredictionEnabled === 'function'`)
      const measure = `(() => { const input = document.querySelector('.mini-composer__mount .composer__input'), style = getComputedStyle(input), card = document.querySelector('.mini-composer__mount .composer'); return { disabled: input.disabled, background: style.backgroundColor, border: style.borderTopWidth + style.borderTopStyle, padding: style.padding, lineHeight: style.lineHeight, height: input.getBoundingClientRect().height, composer: card.getBoundingClientRect().height, color: style.color, shadow: style.boxShadow } })()`
      const enabled = decodeRecord(await page.evaluate(measure))
      await page.evaluate(`window.composerPredictionEnabled(false)`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__input').disabled`)
      const disabled = decodeRecord(await page.evaluate(measure))
      for (const key of ["background", "border", "padding", "lineHeight", "height", "composer", "color", "shadow"]) expect(disabled[key], key).toEqual(enabled[key])
      expect(decodeString(disabled["background"])).toBe("rgba(0, 0, 0, 0)")
    } finally { await page.close() }
  }, 240_000)

  test("a pasted or attached screenshot renders a real thumbnail in the tray and in the sent timeline message", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(composerFixture("?echo=1"))
      await wait(page, `document.querySelector('.mini-composer__mount .composer__input') !== null`)
      await page.evaluate(attachPng("image.png", "image/png", "paste"))
      await wait(page, `document.querySelectorAll('.mini-composer__mount .composer__attachment img').length === 1`)
      await page.evaluate(attachPng("clip.png", "", "input"))
      await wait(page, `document.querySelectorAll('.mini-composer__mount .composer__attachment img').length === 2`)
      await page.evaluate(`(() => { const data = new DataTransfer(); data.items.add(new File(['text'], 'notes.txt', { type: 'text/plain' })); const input = document.querySelector('.mini-composer__mount .composer__file-input'); input.files = data.files; input.dispatchEvent(new Event('change', { bubbles: true })) })()`)
      await wait(page, `document.querySelectorAll('.mini-composer__mount .composer__attachment').length === 3`)
      expect(await page.evaluate(`getComputedStyle(document.querySelector('.mini-composer__mount .composer__attachments')).alignItems`)).toBe("center")
      expect(await page.evaluate(`(() => { const boxes = [...document.querySelectorAll('.mini-composer__mount .composer__attachment')].map((item) => item.getBoundingClientRect()); return boxes.every((box) => Math.abs(box.top + box.height / 2 - boxes[0].top - boxes[0].height / 2) < 1) })()`)).toBe(true)
      await click(page, '.mini-composer__mount .composer__attachment button[aria-label="Remove notes.txt"]')
      const tray = decodeRecord(await page.evaluate(`(() => { const images = [...document.querySelectorAll('.mini-composer__mount .composer__attachment img')]; return { complete: images.map((image) => image.complete), natural: images.map((image) => image.naturalWidth), alts: images.map((image) => image.alt), widths: images.map((image) => Math.round(image.getBoundingClientRect().width)), fit: getComputedStyle(images[0]).objectFit, remove: [...document.querySelectorAll('.mini-composer__mount .composer__attachment button')].map((button) => button.getAttribute('aria-label')), mimes: window.composerRequests().length } })()`))
      expect(decodeArray(decodeBoolean)(tray["complete"])).toEqual([true, true])
      expect(decodeArray(decodeNumber)(tray["natural"]).every((width) => width > 0)).toBe(true)
      expect(decodeArray(decodeString)(tray["alts"])).toEqual(["image.png preview", "clip.png preview"])
      expect(decodeArray(decodeNumber)(tray["widths"])).toEqual([40, 40])
      expect(decodeString(tray["fit"])).toBe("cover")
      expect(decodeArray(decodeString)(tray["remove"])).toEqual(["Remove image.png", "Remove clip.png"])
      await page.evaluate(`window.composerSetDraft('ses_fixture', 'Look at these')`)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__input').value === 'Look at these'`)
      await click(page, ".mini-composer__mount .mini-composer__send")
      await wait(page, `document.querySelectorAll('.transcript-message--user .transcript-message__images img').length === 2`)
      await wait(page, `[...document.querySelectorAll('.transcript-message--user .transcript-message__images img')].every((image) => image.complete && image.naturalWidth > 0)`)
      expect(decodeNumber(await page.evaluate(`document.querySelectorAll('.transcript-message--user .transcript-file').length`))).toBe(0)
      expect(decodeNumber(await page.evaluate(`document.querySelectorAll('.mini-composer__mount .composer__attachment').length`))).toBe(0)
    } finally { await page.close() }
  }, 240_000)

  test("send, composer focus, working dots and the current view use the brand accent, and the user bubble is neutral with no composer leading bar", async () => {
    const page = await browser!.openPage()
    try {
      for (const scheme of ["dark", "light"] as const) {
        await page.setColorScheme(scheme)
        await page.setViewport(1440, 900)
        await page.navigate(composerFixture())
        await wait(page, `document.querySelector('.mini-composer__mount .composer__input') !== null`)
        await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(scheme)}; window.composerSetStatus('running'); window.composerSetMessages([{ kind: "user", id: "msg_manual", text: "Manual question", state: "consumed", delivery: "steer", created: 1 }])`)
        await wait(page, `document.querySelector('.transcript-message__bubble') !== null`)
        await click(page, ".mini-composer__mount .composer__input")
        await type(page, "Draft")
        await wait(page, `document.querySelector('.mini-composer__send:not(:disabled)') !== null`)
        await wait(page, `document.getAnimations().every((animation) => !(animation instanceof CSSTransition))`)
        const colors = decodeRecord(await page.evaluate(`(() => { const style = (selector, property, pseudo) => { const node = document.querySelector(selector); return node ? getComputedStyle(node, pseudo)[property] : '' }; const typing = document.querySelector('.transcript-activity__typing span'); return { send: style('.mini-composer__send', 'color'), fill: style('.mini-composer__send', 'backgroundColor'), bubble: style('.transcript-message__bubble', 'backgroundColor'), focus: style('.mini-composer__mount .composer__body', 'borderTopColor'), bar: style('.mini-composer__mount .composer__body', 'content', '::before'), recess: (() => { const probe = document.createElement('div'); probe.style.background = 'var(--yc-plane-recess)'; document.body.append(probe); const color = getComputedStyle(probe).backgroundColor; probe.remove(); return color })(), typing: typing ? getComputedStyle(typing).backgroundColor : '' } })()`))
        expect(accentDominant(decodeString(colors["fill"])), `${scheme} send fill ${colors["fill"]}`).toBe(true)
        expect(accentDominant(decodeString(colors["focus"])), `${scheme} focus ${colors["focus"]}`).toBe(true)
        expect(decodeString(colors["bubble"]), `${scheme} user bubble is the neutral recess plane`).toBe(decodeString(colors["recess"]))
        expect(decodeString(colors["bar"]), `${scheme} composer has no leading bar`).toBe("none")
        if (decodeString(colors["typing"]) !== "") expect(accentDominant(decodeString(colors["typing"])), `${scheme} working dots`).toBe(true)
        await page.navigate(shell(`&theme=${scheme}`))
        await wait(page, `document.querySelector('.atelier-tabs__tab[aria-selected="true"]') !== null`)
        await wait(page, `document.querySelector('.atelier-tabs__indicator--ready') !== null && document.querySelector('.atelier-tabs__indicator').getAnimations().length === 0 && document.querySelector('.atelier-tabs__tab[aria-selected="true"]').getAnimations().length === 0`)
        const current = decodeRecord(await page.evaluate(`(() => { const tab = document.querySelector('.atelier-tabs__tab[aria-selected="true"]'), indicator = document.querySelector('.atelier-tabs__indicator'), t = tab.getBoundingClientRect(), i = indicator.getBoundingClientRect(); const token = (name) => { const probe = document.createElement('span'); probe.style.color = 'var(' + name + ')'; document.body.append(probe); const value = getComputedStyle(probe).color; probe.remove(); return value }; return { color: getComputedStyle(tab).color, ink: token('--yc-ink'), underline: getComputedStyle(indicator).borderTopColor, under: Math.abs(i.left - t.left) <= 1 && Math.abs(i.width - t.width) <= 1 && i.height >= 1.5 } })()`))
        expect(decodeString(current["color"]), `${scheme} current view text is the ink token`).toBe(decodeString(current["ink"]))
        expect(decodeBoolean(current["under"]), `${scheme} current view underline sits under the selected tab`).toBe(true)
        expect(accentDominant(decodeString(current["underline"])), `${scheme} current view marker edge is accent-hued ${current["underline"]}`).toBe(true)
      }
    } finally { await page.close() }
  }, 240_000)

  test("typing /ui: keeps the suggestions open and Enter inserts the namespaced command", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(composerFixture("?ns=1"))
      await wait(page, `document.querySelector('.mini-composer__mount .composer__input') !== null`)
      await click(page, ".mini-composer__mount .composer__input")
      await type(page, "/ui:")
      await wait(page, `document.querySelector('.mini-composer__mount .mini-composer__suggestions') !== null`)
      const labels = decodeArray(decodeString)(await page.evaluate(`[...document.querySelectorAll('.mini-composer__mount .mini-composer__autocomplete [role="option"] span')].map((node) => node.textContent)`))
      expect(labels).toContain("/ui:review")
      expect(labels).toContain("/ui-design")
      await type(page, "rev")
      await page.pressKey("Enter", "Enter", 13)
      await wait(page, `document.querySelector('.mini-composer__mount .composer__input').value === '/ui:review '`)
      await wait(page, `document.querySelector('.mini-composer__mount .mini-composer__suggestions') === null`)
    } finally { await page.close() }
  }, 240_000)

  test("the model picker opens with a tall scrollable list across providers and a green search focus ring", async () => {
    const page = await browser!.openPage()
    try {
      await page.setColorScheme("dark")
      await page.setViewport(1440, 900)
      await page.navigate(composerFixture("?model=many"))
      await wait(page, `document.querySelector('.mini-composer__mount .model-control__trigger') !== null`)
      await click(page, ".mini-composer__mount .model-control__trigger")
      await wait(page, `document.querySelector('.model-control__surface .mini-picker__search') !== null`)
      await page.evaluate(`document.querySelector('.model-control__surface .mini-picker__search').focus()`)
      const picker = decodeRecord(await page.evaluate(`(() => {
        const surface = document.querySelector('.model-control__surface'), list = surface.querySelector('.mini-picker__list'), box = list.getBoundingClientRect(), search = surface.querySelector('.mini-picker__search')
        const visible = (node) => { const rect = node.getBoundingClientRect(); return rect.bottom > box.top && rect.top < box.bottom }
        return { listHeight: box.height, width: surface.getBoundingClientRect().width, rows: [...list.querySelectorAll('[role="option"]')].filter(visible).length, groups: [...list.querySelectorAll('.mini-picker__group')].filter(visible).length, ring: getComputedStyle(search).outlineColor, ringStyle: getComputedStyle(search).outlineStyle, overflow: getComputedStyle(list).overflowY, top: surface.getBoundingClientRect().top, bottom: surface.getBoundingClientRect().bottom }
      })()`))
      expect(decodeNumber(picker["listHeight"])).toBeGreaterThanOrEqual(260)
      expect(decodeNumber(picker["width"])).toBeGreaterThanOrEqual(340)
      expect(decodeNumber(picker["width"])).toBeLessThanOrEqual(400)
      expect(decodeNumber(picker["rows"])).toBeGreaterThanOrEqual(6)
      expect(decodeNumber(picker["groups"])).toBeGreaterThanOrEqual(2)
      expect(decodeString(picker["overflow"])).toBe("auto")
      expect(decodeString(picker["ringStyle"])).toBe("solid")
      expect(accentDominant(decodeString(picker["ring"])), decodeString(picker["ring"])).toBe(true)
      expect(decodeNumber(picker["top"])).toBeGreaterThanOrEqual(0)
      expect(decodeNumber(picker["bottom"])).toBeLessThanOrEqual(900)
    } finally { await page.close() }
  }, 240_000)
})

describe("transcript", () => {
  const dotSteer = { kind: "synthetic", id: "msg_dot", description: "Install and verify the pinned MCP", text: "Install and verify the pinned MCP by checking config first.", created: 3 }
  const user = (id: string, text: string, state: string) => ({ kind: "user", id, text, state, delivery: "steer", created: new Date("2026-11-20T10:42:00").getTime() })
  const assistant = { kind: "assistant", id: "msg_assistant", created: 4, completed: 5, parts: [{ kind: "reasoning", ordinal: 0, text: "hidden reasoning" }, { kind: "text", ordinal: 1, text: "First reply paragraph.\n\n**Bold** second paragraph." }] }

  test("Dot-steered bubbles carry the ChatGPT corner badge and no Dot text; manual bubbles carry no badge", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(composerFixture())
      await wait(page, `typeof window.composerSetMessages === 'function' && document.querySelector('.mini-composer__mount .composer__input') !== null`)
      await page.evaluate(`window.composerSetMessages([${JSON.stringify(user("msg_manual", "Manual question", "consumed"))}, ${JSON.stringify(dotSteer)}])`)
      await wait(page, `document.querySelectorAll('.transcript-message__bubble').length === 2`)
      const state = decodeRecord(await page.evaluate(`(() => {
        const bubbles = [...document.querySelectorAll('.transcript-message__bubble')]
        const geometry = (bubble) => { const badge = bubble.querySelector('.transcript-message__origin'); if (!badge) return null; const a = badge.getBoundingClientRect(), b = bubble.getBoundingClientRect(); return { dx: a.left + a.width / 2 - b.left, dy: a.top + a.height / 2 - b.top, label: badge.getAttribute('aria-label'), title: badge.getAttribute('title'), size: a.width, glyph: getComputedStyle(badge.querySelector('.provider-logo__glyph')).getPropertyValue('--provider-logo-mask').toLowerCase().includes('openai') } }
        return { manual: geometry(bubbles[0]), steer: geometry(bubbles[1]), text: document.body.innerText, background: getComputedStyle(document.querySelector('.transcript-message__origin')).backgroundColor }
      })()`))
      expect(state["manual"]).toBeNull()
      const steer = decodeRecord(state["steer"])
      expect(decodeString(steer["label"])).toBe("ChatGPT")
      expect(decodeString(steer["title"])).toBe("Sent via ChatGPT")
      expect(Math.abs(decodeNumber(steer["dx"]))).toBeLessThanOrEqual(8)
      expect(Math.abs(decodeNumber(steer["dy"]))).toBeLessThanOrEqual(8)
      expect(decodeBoolean(steer["glyph"])).toBe(true)
      expect(decodeString(state["text"])).not.toContain("Dot steer")
    } finally { await page.close() }
  }, 240_000)

  test("delivery icons replace the clock time: bouncing dots while sending, a check once sent, a green double check once read", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.setColorScheme("dark")
      await page.navigate(composerFixture())
      await wait(page, `typeof window.composerSetMessages === 'function'`)
      await page.evaluate(`document.documentElement.dataset.theme = 'dark'; window.composerSetMessages([{ kind: "user", id: "msg_fixture", text: "Sending text", state: "pending", delivery: "steer", created: new Date("2026-11-20T10:42:00").getTime() }]); window.composerSetMutation('sending')`)
      await wait(page, `document.querySelector('.delivery-status[data-state="sending"]') !== null`)
      const sending = decodeRecord(await page.evaluate(`(() => { const dots = [...document.querySelectorAll('.delivery-status[data-state="sending"] .delivery-status__dots i')]; const receipt = document.querySelector('.transcript-message__receipt'); return { count: dots.length, names: dots.map((dot) => getComputedStyle(dot).animationName), delays: dots.map((dot) => getComputedStyle(dot).animationDelay), running: dots.map((dot) => dot.getAnimations().some((animation) => animation.playState === 'running')), label: receipt.getAttribute('aria-label') } })()`))
      expect(decodeNumber(sending["count"])).toBe(3)
      expect(decodeArray(decodeString)(sending["names"])).toEqual(["delivery-dot", "delivery-dot", "delivery-dot"])
      expect(new Set(decodeArray(decodeString)(sending["delays"])).size).toBe(3)
      expect(decodeArray(decodeBoolean)(sending["running"])).toEqual([true, true, true])
      expect(decodeString(sending["label"])).toBe("Sending")
      const receipt = `document.querySelector('.transcript-message__receipt')`
      expect(await page.evaluate(`${receipt}.hasAttribute('title')`, decodeBoolean)).toBe(false)
      await page.evaluate(`${receipt}.focus()`)
      await wait(page, `document.activeElement === ${receipt} && document.getElementById(${receipt}.getAttribute('aria-describedby'))?.getAttribute('role') === 'tooltip'`)
      expect(decodeString(await page.evaluate(`document.querySelector('.owned-tooltip').textContent`))).toMatch(/Sending prompt · .*\d/)
      await page.pressEscape()
      await wait(page, `!document.querySelector('.owned-tooltip') && document.activeElement === ${receipt}`)
      await page.setReducedMotion(true)
      const reduced = decodeRecord(await page.evaluate(`(() => { const dots = [...document.querySelectorAll('.delivery-status__dots i')]; return { names: dots.map((dot) => getComputedStyle(dot).animationName), running: dots.some((dot) => dot.getAnimations().length > 0) } })()`))
      expect(decodeArray(decodeString)(reduced["names"])).toEqual(["none", "none", "none"])
      expect(decodeBoolean(reduced["running"])).toBe(false)
      await page.setReducedMotion(false)

      await page.evaluate(`window.composerSetMutation(null); window.composerSetMessages([${JSON.stringify(user("msg_sent", "Sent text", "promoted"))}, ${JSON.stringify(user("msg_read", "Read text", "consumed"))}])`)
      await wait(page, `document.querySelectorAll('.delivery-status').length === 2`)
      const done = decodeRecord(await page.evaluate(`(() => {
        const [sent, read] = [...document.querySelectorAll('.delivery-status')]
        return { sent: { state: sent.dataset.state, svgs: sent.querySelectorAll('svg').length, double: sent.querySelector('.delivery-status__double') !== null, label: sent.closest('.transcript-message__receipt').getAttribute('aria-label') },
          read: { state: read.dataset.state, double: read.querySelector('.delivery-status__double') !== null, label: read.closest('.transcript-message__receipt').getAttribute('aria-label'), color: getComputedStyle(read).color, hint: read.closest('.transcript-message__receipt').getAttribute('data-tooltip') },
          bubbleBackground: getComputedStyle(document.querySelector('.transcript-message__bubble')).backgroundColor, canvas: getComputedStyle(document.body).backgroundColor,
          visibleTime: [...document.querySelectorAll('.transcript-message--user')].some((message) => /\\b\\d{1,2}:\\d{2}\\b/.test(message.innerText)) }
      })()`))
      const sent = decodeRecord(done["sent"])
      const read = decodeRecord(done["read"])
      expect(sent).toEqual({ state: "sent", svgs: 1, double: false, label: "Sent" })
      expect(decodeString(read["state"])).toBe("read")
      expect(decodeBoolean(read["double"])).toBe(true)
      expect(decodeString(read["label"])).toBe("Read by YCoding")
      expect(accentDominant(decodeString(read["color"]))).toBe(true)
      expect(contrast(decodeString(read["color"]), decodeString(done["canvas"]))).toBeGreaterThanOrEqual(3)
      expect(decodeString(read["hint"])).toMatch(/Read by YCoding · .*\d/)
      expect(decodeBoolean(done["visibleTime"])).toBe(false)
    } finally { await page.close() }
  }, 240_000)

  test("the copy icon on user and assistant messages copies each message's exact text without shifting layout", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(composerFixture())
      await wait(page, `typeof window.composerSetMessages === 'function'`)
      await page.evaluate(`window.composerSetMessages([${JSON.stringify(user("msg_user", "Copy this exact\ntext with  spacing", "consumed"))}, ${JSON.stringify(assistant)}])`)
      await wait(page, `document.querySelectorAll('.transcript-message__copy').length === 2`)
      await page.evaluate(`window.__written = []; const original = navigator.clipboard.writeText.bind(navigator.clipboard); navigator.clipboard.writeText = (text) => { window.__written.push(text); return original(text).catch(() => undefined) }`)
      const geometry = () => page.evaluate(`[...document.querySelectorAll('.transcript-message')].map((node) => Math.round(node.getBoundingClientRect().height * 10) / 10)`)
      const before = decodeArray(decodeNumber)(await geometry())
      const targets = [".transcript-message--user .transcript-message__copy", ".transcript-message--assistant .transcript-message__copy"]
      const expected = ["Copy this exact\ntext with  spacing", "First reply paragraph.\n\n**Bold** second paragraph."]
      for (const [index, selector] of targets.entries()) {
        const article = selector.split(" ")[0]!
        const at = await point(page, article)
        await page.mouse("mouseMoved", decodeNumber(at["x"]), decodeNumber(at["y"]))
        await click(page, selector)
        await wait(page, `document.querySelector(${JSON.stringify(selector)}).getAttribute('aria-label') === 'Copied'`)
        expect(decodeArray(decodeString)(await page.evaluate(`window.__written`))[index]).toBe(expected[index]!)
        expect(decodeString(await page.evaluate(`document.querySelector(${JSON.stringify(selector)}).dataset.state`))).toBe("copied")
      }
      expect(decodeArray(decodeNumber)(await geometry())).toEqual(before)
      await wait(page, `document.querySelector('.transcript-message__copy').getAttribute('aria-label') === 'Copy message'`)
      expect(decodeString(await page.evaluate(`document.querySelector('.transcript-message--assistant').innerText`))).not.toContain("hidden reasoning")

      await page.evaluate(`navigator.clipboard.writeText = () => Promise.reject(new Error('blocked')); window.__selected = []; document.addEventListener('copy', () => window.__selected.push(document.getSelection().toString()))`)
      await click(page, targets[0]!)
      await wait(page, `document.querySelector(${JSON.stringify(targets[0])}).dataset.state === 'copied'`)
      expect(decodeArray(decodeString)(await page.evaluate(`window.__selected`))).toEqual([expected[0]!])
    } finally { await page.close() }
  }, 240_000)
})

describe("workspace shell", () => {
  for (const view of ["board", "timeline", "focus"]) test(`${view} composer keeps suggestions and pasted and attached thumbnails visible and interactive`, async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(shell(`&sessionView=${view}`))
      const field = ".composer-resident .composer__input"
      const option = '.composer-resident [role="option"][aria-selected="true"]'
      const hit = (selector: string) => page.evaluate(`(() => {
        const item = document.querySelector('${selector}')
        const rect = item.getBoundingClientRect()
        return item.checkVisibility() && rect.width > 0 && rect.height > 0 && item.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2))
      })()`)
      await wait(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === '${view}' && document.querySelector('${field}')?.disabled === false`)
      await click(page, field)
      await type(page, "/")
      await wait(page, `!!document.querySelector('${option}')`)
      expect(await hit(option)).toBe(true)
      await page.pressKey("ArrowDown", "ArrowDown", 40)
      const command = await page.evaluate(`document.querySelector('${option} span').textContent`, decodeString)
      await page.pressKey("Enter", "Enter", 13)
      await type(page, "@")
      await wait(page, `document.querySelector('${option} span')?.textContent.startsWith('@')`)
      const mention = await page.evaluate(`document.querySelector('${option} span').textContent`, decodeString)
      await click(page, option)
      await page.evaluate(attachPng("image.png", "image/png", "paste"))
      await page.evaluate(attachPng("clip.png", "", "input"))
      await wait(page, `document.querySelectorAll('.composer-resident .composer__attachment img').length === 2 && [...document.querySelectorAll('.composer-resident .composer__attachment img')].every(image => image.naturalWidth > 0)`)
      for (const name of ["image.png", "clip.png"]) {
        expect(await hit(`.composer-resident img[alt="${name} preview"]`)).toBe(true)
        await click(page, `.composer-resident button[aria-label="Remove ${name}"]`)
      }
      expect(await page.evaluate(`document.querySelectorAll('.composer-resident .composer__attachment').length`)).toBe(0)
      expect(await page.evaluate(`document.querySelector('${field}').value`)).toBe(`${command} ${mention} `)
    } finally { await page.close() }
  }, 240_000)

  test("the slash-command suggestions are not cramped above the composer", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(shell())
      await wait(page, `document.querySelector('.composer-resident .composer__input') !== null`)
      await click(page, ".composer-resident .composer__input")
      await type(page, "/")
      await wait(page, `document.querySelector('.composer-resident .mini-composer__suggestions') !== null`)
      const popover = decodeRecord(await page.evaluate(`(() => { const box = document.querySelector('.composer-resident .mini-composer__suggestions').getBoundingClientRect(), options = document.querySelectorAll('.composer-resident .mini-composer__autocomplete [role="option"]').length; return { height: box.height, options, top: box.top } })()`))
      expect(decodeNumber(popover["options"])).toBeGreaterThanOrEqual(5)
      expect(decodeNumber(popover["height"])).toBeGreaterThanOrEqual(Math.min(220, 36 * decodeNumber(popover["options"]) + 44))
      expect(decodeNumber(popover["top"])).toBeGreaterThanOrEqual(56)
    } finally { await page.close() }
  }, 240_000)

  test("workspace destinations in the Sessions sheet stay legible on hover in both themes", async () => {
    const page = await browser!.openPage()
    try {
      for (const scheme of ["dark", "light"] as const) {
        await page.setColorScheme(scheme)
        await page.setViewport(1440, 900)
        await page.navigate(shell(`&theme=${scheme}`))
        await openSessionsSheet(page)
        await wait(page, `document.querySelectorAll('.overlay--sessions-sheet .destinations__item').length >= 5`)
        const ids = decodeArray(decodeString)(await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .destinations__item')].map((item) => item.dataset.destination)`))
        for (const id of ids) {
          const selector = `.overlay--sessions-sheet .destinations__item[data-destination="${id}"]`
          const at = await point(page, selector)
          await page.mouse("mouseMoved", decodeNumber(at["x"]), decodeNumber(at["y"]))
          await Bun.sleep(300)
          const measured = decodeRecord(await page.evaluate(`(() => {
            const item = document.querySelector(${JSON.stringify(selector)}), label = item.querySelector('.destinations__label'), badge = item.querySelector('.destinations__badge');
            const box = label.getBoundingClientRect(), icon = item.querySelector(':scope > svg').getBoundingClientRect(), outer = item.getBoundingClientRect();
            const middle = rect => (rect.top + rect.bottom) / 2;
            const backdrop = (node) => { for (let current = node; current; current = current.parentElement) { const color = getComputedStyle(current).backgroundColor; if (!/^rgba\\(.*, 0\\)$/.test(color) && color !== 'transparent') return color } return getComputedStyle(document.documentElement).backgroundColor };
            return { hovered: item.matches(':hover'), background: backdrop(item), label: getComputedStyle(label).color, badge: badge ? [getComputedStyle(badge).color, backdrop(badge)] : null, inside: box.left >= outer.left - 1 && box.right <= outer.right + 1 && box.top >= outer.top - 1 && box.bottom <= outer.bottom + 1, badgeInside: badge ? badge.getBoundingClientRect().right <= outer.right + 1 : true, aligned: icon.width > 0 && icon.height > 0 && Math.abs(middle(icon) - middle(box)) <= 2 && middle(box) > outer.top && middle(box) < outer.bottom };
          })()`))
          expect(decodeBoolean(measured["hovered"])).toBe(true)
          expect(contrast(decodeString(measured["label"]), decodeString(measured["background"])), `${scheme} ${id} label`).toBeGreaterThanOrEqual(4.5)
          expect(decodeBoolean(measured["inside"]), `${scheme} ${id} label inside`).toBe(true)
          expect(decodeBoolean(measured["badgeInside"]), `${scheme} ${id} badge inside`).toBe(true)
          expect(decodeBoolean(measured["aligned"]), `${scheme} ${id} icon and label stay centered in the row`).toBe(true)
          if (measured["badge"] !== null) {
            const [color, background] = decodeArray(decodeString)(measured["badge"])
            expect(contrast(color!, background!), `${scheme} ${id} badge`).toBeGreaterThanOrEqual(4.5)
          }
        }
      }
    } finally { await page.close() }
  }, 240_000)

  test("session rows and workspace destinations activate on the first real click, even with the search field focused", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(shell())
      await openSessionsSheet(page)
      await wait(page, `document.querySelector('.overlay--sessions-sheet [data-session-id="ses_running"]') !== null`)
      await click(page, '.overlay--sessions-sheet input[aria-label="Search sessions"]')
      expect(decodeString(await page.evaluate(`document.activeElement.getAttribute('aria-label')`))).toBe("Search sessions")
      await click(page, '.overlay--sessions-sheet [data-session-id="ses_running"]')
      await wait(page, `document.querySelector('.overlay--sessions-sheet') === null && location.search.includes('ses_running')`)
      await openSessionsSheet(page)
      await click(page, '.overlay--sessions-sheet .destinations__item[data-destination="projects"]')
      await wait(page, `location.pathname === '/remote/projects'`)
      await openSessionsSheet(page)
      await click(page, '.overlay--sessions-sheet .destinations__item[data-destination="sessions"]')
      await wait(page, `location.pathname === '/remote/sessions'`)
    } finally { await page.close() }
  }, 240_000)
})

describe("pending tray", () => {
  test.each([390, 1440])("fits pending previews and both actions at %i pixels", async (width) => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(shell("&queued=0"))
      await wait(page, `typeof window.remoteSetPendingInputs === 'function' && document.querySelector('.composer-resident .composer__input') !== null`)
      await page.evaluate(`window.remoteSetPendingInputs(${JSON.stringify([
        row("msg_long", "Synthetic pending preview ".repeat(90).trim()), row("msg_short", "Short preview"),
      ])}); void 0`)
      await wait(page, `document.querySelector('.pending-tray__preview')?.textContent.endsWith('..')`)
      await click(page, ".pending-tray__toggle")
      const expanded = decodeRecord(await page.evaluate(`(() => {
        const toggle = document.querySelector('.pending-tray__toggle');
        const r = toggle.getBoundingClientRect();
        return { active: toggle.getAttribute('aria-expanded'), hit: document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)?.outerHTML.slice(0, 140), rows: [...document.querySelectorAll('.pending-tray__text')].map(node => node.textContent.slice(0, 100)) };
      })()`))
      expect(expanded).toMatchObject({ active: "true" })
      await wait(page, `document.querySelectorAll('.pending-tray__item').length === 2 && document.querySelector('.pending-tray__text')?.textContent.endsWith('..')`)
      expect(decodeBoolean(await page.evaluate(`(() => {
        const [long, short] = document.querySelectorAll('.pending-tray__text');
        return long.textContent.endsWith('..') && !long.textContent.includes('…') && short.textContent === 'Short preview' && Array.from(document.querySelectorAll('.pending-tray__item')).every(row => {
          const bounds = row.getBoundingClientRect();
          return ['Steer now', 'Copy to composer', 'Delete'].every(label => {
            const button = row.querySelector('[aria-label="' + label + '"]');
            const b = button?.getBoundingClientRect();
            return !!b && b.width > 0 && b.left >= bounds.left && b.right <= Math.min(innerWidth, bounds.right);
          });
        });
      })()`))).toBe(true)
      await captureActions(page, `web-pending-${width}`)
    } finally { await page.close() }
  }, 240_000)

  const row = (id: string, text: string, delivery: "queue" | "steer" = "queue") => ({ id, sessionID: "ses_fixture", admittedSeq: 2, timeCreated: 2, type: "user", delivery, data: { text } })
  const rows = [
    row("msg_q1", "First queued message that is long enough to be previewed on one line"),
    { id: "msg_json", sessionID: "ses_fixture", admittedSeq: 3, timeCreated: 3, type: "synthetic", delivery: "queue", data: { text: "{\"internal\":true}", description: "Internal", metadata: { contextSource: "session-state" } } },
    { id: "msg_compact", sessionID: "ses_fixture", admittedSeq: 4, timeCreated: 4, type: "compaction", delivery: "queue" },
    row("msg_q2", "Second queued message"),
    row("msg_q3", "Third queued message"),
    row("msg_steer", "Steer prompt about to be promoted", "steer"),
  ]
  test.each([390, 1440])("fits pending previews and both actions at %i pixels", async (width) => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(shell("&queued=0"))
      await wait(page, `typeof window.remoteSetPendingInputs === 'function' && document.querySelector('.composer-resident .composer__input')`)
      await page.evaluate(`window.remoteSetPendingInputs(${JSON.stringify([
        row("msg_long", "Synthetic pending preview ".repeat(90).trim()), row("msg_short", "Short preview"),
      ])}).then(() => true)`)
      await wait(page, `document.querySelector('.pending-tray__preview')?.textContent.endsWith('..')`)
      await click(page, ".pending-tray__toggle")
      await wait(page, `document.querySelectorAll('.pending-tray__item').length === 2 && document.querySelector('.pending-tray__text')?.textContent.endsWith('..')`)
      expect(await page.evaluate(`(() => {
        const [long, short] = document.querySelectorAll('.pending-tray__text');
        return long.textContent.endsWith('..') && !long.textContent.includes('…') && short.textContent === 'Short preview' && Array.from(document.querySelectorAll('.pending-tray__item')).every(row => {
          const bounds = row.getBoundingClientRect();
          return ['Steer now', 'Copy to composer', 'Delete'].every(label => {
            const button = row.querySelector('[aria-label="' + label + '"]');
            const b = button?.getBoundingClientRect();
            return !!b && b.width > 0 && b.left >= bounds.left && b.right <= Math.min(innerWidth, bounds.right);
          });
        });
      })()`)).toBe(true)
    } finally { await page.close() }
  }, 240_000)
  const itemTexts = (page: Page) => page.evaluate(`[...document.querySelectorAll('.pending-tray__item .pending-tray__text')].map((node) => node.textContent)`)
  const operations = async (page: Page) => decodeArray(decodeRecord)(await page.evaluate(`window.remotePendingOperations.map((entry) => ({ operation: entry.operation, messageID: entry.input.messageID }))`))

  test("is hidden when nothing is pending and lists only user-authored messages above the composer field", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(shell("&queued=0"))
      await wait(page, `document.querySelector('.composer-resident .composer__input') !== null && typeof window.remoteSetPendingInputs === 'function'`)
      expect(decodeBoolean(await page.evaluate(`document.querySelector('.pending-tray') === null`))).toBe(true)
      await page.evaluate(`window.remoteSetPendingInputs(${JSON.stringify(rows)}); void 0`)
      await wait(page, `document.querySelector('.pending-tray__toggle') !== null`)
      const collapsed = decodeRecord(await page.evaluate(`(() => {
        const tray = document.querySelector('.pending-tray'), toggle = tray.querySelector('.pending-tray__toggle'), card = document.querySelector('.composer-resident .mini-composer__input-wrap')
        const t = tray.getBoundingClientRect(), i = card.getBoundingClientRect()
        return { expanded: toggle.getAttribute('aria-expanded'), text: toggle.innerText, list: tray.querySelector('.pending-tray__list') !== null, gap: i.top - t.bottom, trayWidth: t.width, inputWidth: i.width, shadow: getComputedStyle(tray).boxShadow, preview: getComputedStyle(tray.querySelector('.pending-tray__preview')).textOverflow, label: tray.getAttribute('aria-label') }
      })()`))
      expect(collapsed).toMatchObject({ expanded: "false", list: false, preview: "clip", label: "Pending messages" })
      expect(decodeString(collapsed["text"])).toContain("3 pending")
      expect(decodeString(collapsed["text"])).toContain("First queued message that is long enough")
      expect(decodeString(collapsed["text"])).not.toContain("internal")
      expect(decodeString(collapsed["text"])).not.toContain("Steer prompt")
      expect(decodeString(collapsed["shadow"])).not.toBe("none")
      expect(decodeNumber(collapsed["gap"])).toBeGreaterThanOrEqual(0)
      expect(decodeNumber(collapsed["gap"])).toBeLessThanOrEqual(24)
      expect(Math.abs(decodeNumber(collapsed["trayWidth"]) - decodeNumber(collapsed["inputWidth"]))).toBeLessThanOrEqual(24)

      await click(page, ".pending-tray__toggle")
      await wait(page, `document.querySelector('.pending-tray__list') !== null`)
      expect(decodeArray(decodeString)(await itemTexts(page))).toEqual(["First queued message that is long enough to be previewed on one line", "Second queued message", "Third queued message"])
      const labels = decodeArray(decodeString)(await page.evaluate(`[...document.querySelectorAll('.pending-tray__item button')].map((button) => button.getAttribute('aria-label'))`))
      expect(labels).toEqual(Array.from({ length: 3 }, () => ["Steer now", "Copy to composer", "Delete"]).flat())
      expect(decodeNumber(await page.evaluate(`document.querySelector('.pending-tray__action').getBoundingClientRect().width`))).toBeGreaterThanOrEqual(32)
      await click(page, ".pending-tray__toggle")
      await wait(page, `document.querySelector('.pending-tray__list') === null`)
    } finally { await page.close() }
  }, 240_000)

  test("Remove and Steer now issue the relay operations, the row leaves or switches, and a stale input shows a short note", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(shell("&queued=0"))
      await wait(page, `typeof window.remoteSetPendingInputs === 'function' && document.querySelector('.composer-resident .composer__input') !== null`)
      await page.evaluate(`window.remoteSetPendingInputs(${JSON.stringify(rows)}); void 0`)
      await wait(page, `document.querySelector('.pending-tray__toggle') !== null`)
      await click(page, ".pending-tray__toggle")
      await wait(page, `document.querySelectorAll('.pending-tray__item').length === 3`)
      const action = (index: number, label: string) => `.pending-tray__item:nth-child(${index}) button[aria-label="${label}"]`

      await click(page, action(2, "Delete"))
      await wait(page, `document.querySelectorAll('.pending-tray__item').length === 2`)
      expect(decodeArray(decodeString)(await itemTexts(page))).toEqual(["First queued message that is long enough to be previewed on one line", "Third queued message"])
      expect(await operations(page)).toEqual([{ operation: "session.pending.remove", messageID: "msg_q2" }])

      await click(page, action(1, "Steer now"))
      await wait(page, `document.querySelectorAll('.pending-tray__item').length === 1`)
      expect(await operations(page)).toEqual([{ operation: "session.pending.remove", messageID: "msg_q2" }, { operation: "session.pending.steer", messageID: "msg_q1" }])
      expect(decodeArray(decodeString)(await itemTexts(page))).toEqual(["Third queued message"])

      await page.evaluate(`window.remoteStaleInput('msg_q3'); void 0`)
      await wait(page, `document.querySelector('.pending-tray__action') !== null && !document.querySelector('.pending-tray__action').disabled`)
      const target = await point(page, action(1, "Delete"))
      await page.mouse("mouseMoved", decodeNumber(target["x"]), decodeNumber(target["y"]))
      await wait(page, `document.querySelector('.owned-tooltip')?.textContent === 'Delete' && document.querySelector('.owned-tooltip').getBoundingClientRect().top > 0`)
      await click(page, action(1, "Delete"))
      await wait(page, `document.querySelector('.pending-tray__note') !== null`)
      expect(decodeString(await page.evaluate(`document.querySelector('.pending-tray__note').textContent`))).toBe("That input is no longer pending.")
      expect(decodeString(await page.evaluate(`document.querySelector('.pending-tray__note').getAttribute('role')`))).toBe("status")
      await wait(page, `document.querySelector('.pending-tray__toggle') === null`)
      expect((await operations(page)).at(-1)).toEqual({ operation: "session.pending.remove", messageID: "msg_q3" })
    } finally { await page.close() }
  }, 240_000)
})

test("sent message actions delete unread messages and retain a newly read message when its open menu submits", async () => {
  const page = await browser!.openPage()
  const user = (id: string, text: string, origin: string, consumed?: number) => ({ id, type: "user", text, metadata: { inputOrigin: origin }, time: { created: 3, consumed } })
  const fixture = [
    user("msg_action_read", "Synthetic already read", "direct", 4),
    user("msg_action_peer", "Synthetic non-owned", "plugin"),
    user("msg_action_unread", "Synthetic delete before read", "direct"),
    user("msg_action_race", "Synthetic read while menu is open", "direct"),
  ]
  try {
    await page.setViewport(1440, 900)
    await page.navigate(shell("&queued=0"))
    await wait(page, `typeof window.remoteSetSentMessages === 'function' && document.querySelector('.composer-resident .composer__input')`)
    await wait(page, `document.body.textContent.includes('Updated the session sync and verified the targeted tests.')`)
    await page.evaluate(`window.remoteSetSentMessages(${JSON.stringify(fixture)}).then(() => true)`)
    await wait(page, `document.body.textContent.includes('Synthetic delete before read')`)
    await wait(page, `document.querySelectorAll('.message-delete__menu-button').length === 2`)
    expect(await page.evaluate(`document.querySelectorAll('.transcript-message--user .delivery-status[data-state="read"]').length`)).toBe(1)
    await page.evaluate(`document.querySelectorAll('.message-delete__menu-button')[0].click()`)
    await wait(page, `document.querySelector('.message-delete__menu button')?.textContent === 'Delete'`)
    await captureActions(page, "web-sent-unread-menu")
    await page.evaluate(`document.querySelector('.message-delete__menu button').click()`)
    await wait(page, `!document.body.textContent.includes('Synthetic delete before read')`)
    await page.evaluate(`document.querySelector('.message-delete__menu-button').click(); window.remoteReadSentMessage('msg_action_race'); void 0`)
    await wait(page, `document.querySelectorAll('.transcript-message--user .delivery-status[data-state="read"]').length === 2`)
    await page.evaluate(`document.querySelector('.message-delete__menu button').click()`)
    await wait(page, `document.querySelector('.message-delete__error')?.textContent === 'YCoding has already read this message.'`)
    expect(await page.evaluate(`document.body.textContent.includes('Synthetic read while menu is open') && !document.querySelector('.message-delete__menu-button')`)).toBe(true)
    await captureActions(page, "web-sent-read-refusal")
  } finally { await page.close() }
}, 240_000)

describe("markdown", () => {
  const code = "const answer: Promise<number> = 42 // keep\n\tfunction run() {\n  return `x`\n}"
  const longLine = `const long = "${"wrap-me ".repeat(40)}"`
  const prose = ["# Plan", "", "1. First `npm test` step", "2. **Second** step", "", "- bullet item", "", "```ts", code, "```", "", "```ts", longLine, "```", "", "```", "plain text", "```"].join("\n")
  const assistant = { kind: "assistant", id: "msg_md", created: 4, completed: 5, parts: [{ kind: "text", ordinal: 0, text: prose }] }
  const userMessage = { kind: "user", id: "msg_user_md", text: "Please read `file.ts` and **fix** it\n\n- one\n- two", state: "consumed", delivery: "steer", created: 3 }

  test("renders user and assistant bodies as Markdown with a TypeScript code card", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(composerFixture())
      await wait(page, `typeof window.composerSetMessages === 'function'`)
      await page.evaluate(`window.composerSetMessages([${JSON.stringify(userMessage)}, ${JSON.stringify(assistant)}])`)
      await wait(page, `document.querySelectorAll('.transcript-md__code').length === 3`)
      const state = decodeRecord(await page.evaluate(`(() => {
        const assistantNode = document.querySelector('.transcript-message--assistant'), userNode = document.querySelector('.transcript-message--user')
        const card = document.querySelector('.transcript-md__code')
        const head = card.querySelector('.transcript-md__code-head')
        const buttons = [...head.querySelectorAll('button')]
        return {
          heading: assistantNode.querySelector('[role="heading"]')?.textContent, headingLevel: assistantNode.querySelector('[role="heading"]')?.getAttribute('aria-level'),
          ordered: assistantNode.querySelectorAll('ol > li').length, bullets: assistantNode.querySelectorAll('ul > li').length,
          inline: [...assistantNode.querySelectorAll('p code')].map((node) => node.textContent), strong: assistantNode.querySelector('strong')?.textContent,
          userInline: userNode.querySelector('code')?.textContent, userStrong: userNode.querySelector('strong')?.textContent, userBullets: userNode.querySelectorAll('li').length,
          labels: [...document.querySelectorAll('.transcript-md__code-lang')].map((node) => node.textContent.trim()),
          iconPath: head.querySelector('.transcript-md__code-lang svg path')?.getAttribute('d'),
          buttons: buttons.map((button) => ({ label: button.getAttribute('aria-label') ?? button.textContent.trim(), text: button.textContent.trim(), pressed: button.getAttribute('aria-pressed'), action: button.dataset.action })),
          radius: getComputedStyle(card).borderTopLeftRadius, overflow: getComputedStyle(card).overflow, headBackground: getComputedStyle(head).backgroundColor, cardBackground: getComputedStyle(card).backgroundColor,
          tokenKinds: [...new Set([...card.querySelectorAll('.code-token')].map((node) => node.className))].sort(), keyword: card.querySelector('.code-token--keyword')?.textContent, bodyText: card.querySelector('pre code').textContent,
          font: getComputedStyle(card.querySelector('pre code')).fontFamily, plainTokens: document.querySelectorAll('.transcript-md__code:last-of-type .code-token').length,
          headHeight: head.getBoundingClientRect().height,
        }
      })()`))
      expect(state).toMatchObject({ heading: "Plan", headingLevel: "1", ordered: 2, bullets: 1, strong: "Second", userInline: "file.ts", userStrong: "fix", userBullets: 2 })
      expect(decodeArray(decodeString)(state["inline"])).toContain("npm test")
      expect(decodeArray(decodeString)(state["labels"])).toEqual(["TypeScript", "TypeScript", "Code"])
      expect(decodeString(state["iconPath"])).toBe("M8 7l-5 5 5 5")
      expect(decodeArray(decodeRecord)(state["buttons"])).toEqual([
        { label: "Wrap lines", text: "", pressed: "false", action: "wrap" },
        { label: "Copy code", text: "", pressed: null, action: "copy" },
      ])
      expect(decodeString(state["radius"])).toBe("8px")
      expect(decodeString(state["font"])).toMatch(/JetBrains Mono|monospace/)
      expect(decodeString(state["bodyText"])).toBe(code)
      expect(decodeString(state["keyword"])).toBe("const")
      expect(decodeArray(decodeString)(state["tokenKinds"])).toEqual(expect.arrayContaining(["code-token code-token--keyword", "code-token code-token--comment", "code-token code-token--number", "code-token code-token--type", "code-token code-token--string", "code-token code-token--function"]))
      expect(decodeString(state["headBackground"])).not.toBe(decodeString(state["cardBackground"]))
      expect(decodeNumber(state["headHeight"])).toBeLessThanOrEqual(48)
    } finally { await page.close() }
  }, 240_000)

  test("Wrap lines flips aria-pressed and wraps the long line; Copy code writes the exact raw code and shows Copied", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(900, 900)
      await page.navigate(composerFixture())
      await wait(page, `typeof window.composerSetMessages === 'function'`)
      await page.evaluate(`window.composerSetMessages([${JSON.stringify(assistant)}])`)
      await wait(page, `document.querySelectorAll('.transcript-md__code').length === 3`)
      await page.evaluate(`document.querySelectorAll('.transcript-md__code').forEach((card, index) => { card.dataset.index = String(index) })`)
      const metrics = () => page.evaluate(`(() => { const card = document.querySelectorAll('.transcript-md__code')[1], pre = card.querySelector('pre'), button = card.querySelector('[data-action="wrap"]'); return { pressed: button.getAttribute('aria-pressed'), whiteSpace: getComputedStyle(pre).whiteSpace, overflows: pre.scrollWidth > pre.clientWidth + 1, headStill: card.querySelector('.transcript-md__code-head').getBoundingClientRect().width, cardWidth: card.getBoundingClientRect().width } })()`)
      const before = decodeRecord(await metrics())
      expect(before).toMatchObject({ pressed: "false", whiteSpace: "pre", overflows: true })
      await page.evaluate(`document.querySelectorAll('.transcript-md__code')[1].scrollIntoView()`)
      await click(page, '[data-index="1"] [data-action="wrap"]')
      await wait(page, `document.querySelectorAll('.transcript-md__code')[1].querySelector('[data-action="wrap"]').getAttribute('aria-pressed') === 'true'`)
      const after = decodeRecord(await metrics())
      expect(after).toMatchObject({ pressed: "true", whiteSpace: "pre-wrap", overflows: false })
      expect(decodeNumber(after["headStill"])).toBe(decodeNumber(before["headStill"]))
      await click(page, '[data-index="1"] [data-action="wrap"]')
      await wait(page, `document.querySelectorAll('.transcript-md__code')[1].querySelector('[data-action="wrap"]').getAttribute('aria-pressed') === 'false'`)

      await page.evaluate(`window.__written = []; const original = navigator.clipboard.writeText.bind(navigator.clipboard); navigator.clipboard.writeText = (text) => { window.__written.push(text); return original(text).catch(() => undefined) }`)
      await page.evaluate(`document.querySelectorAll('.transcript-md__code')[0].scrollIntoView()`)
      await click(page, '[data-index="0"] [data-action="copy"]')
      await wait(page, `document.querySelector('.transcript-md__code [data-action="copy"]').getAttribute('aria-label') === 'Copied'`)
      expect(decodeArray(decodeString)(await page.evaluate(`window.__written`))).toEqual([code])
      expect(decodeBoolean(await page.evaluate(`document.querySelector('.transcript-md__code [data-action="copy"] svg path').getAttribute('d') === 'M5 12.5l4.5 4.5L19 7'`))).toBe(true)
      await wait(page, `document.querySelector('.transcript-md__code [data-action="copy"]').getAttribute('aria-label') === 'Copy code'`)
    } finally { await page.close() }
  }, 240_000)

  for (const outcome of ["ok", "failed"] as const) test(`a prompt acknowledged as ${outcome === "ok" ? "accepted" : "rejected"} after a newer draft was typed leaves that draft, its selection and attachment untouched`, async () => {
    const page = await browser!.openPage()
    const scope = ".composer-resident:not([inert])"
    const field = `document.querySelector('${scope} textarea')`
    const intact = (from: number, to: number, focused = true) => page.evaluate(`${field} === window.sentField && ${field}.value === 'Draft B notes' && ${field}.selectionStart === ${from} && ${field}.selectionEnd === ${to} && (document.activeElement === ${field} || ${!focused}) && document.querySelectorAll('${scope} .composer__attachment').length === 1`)
    try {
      await page.setViewport(1440, 900)
      await page.navigate(shell("&promptOutcome=hold"))
      await wait(page, `${field} && !${field}.disabled`)
      await click(page, `${scope} textarea`)
      await page.evaluate(`window.sentField = ${field}`)
      await type(page, "Prompt A")
      await page.pressKey("Enter", "Enter", 13, "\r")
      await wait(page, `window.remoteOperationReport().operations['session.prompt'] === 1 && ${field}.value === ''`)
      await type(page, "Draft B notes")
      await page.evaluate(`(() => {
        const input = ${field}
        const data = new DataTransfer()
        data.items.add(new File([Uint8Array.from(atob('${png}'), c => c.charCodeAt(0))], 'newer.png', { type: 'image/png' }))
        for (const type of ['dragover', 'drop']) input.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: data }))
      })()`)
      await wait(page, `document.querySelectorAll('${scope} .composer__attachment').length === 1`)
      await page.evaluate(`${field}.focus(); ${field}.setSelectionRange(2, 7)`)
      expect(await intact(2, 7), "before the acknowledgement").toBe(true)
      await page.evaluate(`window.remoteReleasePrompt(${JSON.stringify(outcome)})`)
      if (outcome === "failed") {
        await wait(page, `!!document.querySelector('${scope} .composer__held-switch')`)
        expect(decodeString(await page.evaluate(`document.querySelector('${scope} .composer__held-preview').textContent`))).toBe("Prompt A")
        expect(await intact(2, 7), "after the rejection").toBe(true)
        await click(page, `${scope} .composer__held-switch button.button--ghost`)
        await wait(page, `!document.querySelector('${scope} .composer__held-switch')`)
      } else {
        await wait(page, `document.querySelectorAll('.transcript-message__receipt[aria-label="Sending"]').length === 0`)
        expect(await page.evaluate(`!document.querySelector('${scope} .composer__held-switch')`)).toBe(true)
      }
      expect(await intact(2, 7, outcome === "ok"), "after the acknowledgement settled").toBe(true)
    } finally { await page.close() }
  }, 240_000)

  test("syntax colors and the card keep 4.5:1 in dark and light", async () => {
    const page = await browser!.openPage()
    try {
      for (const scheme of ["dark", "light"] as const) {
        await page.setColorScheme(scheme)
        await page.setViewport(1440, 900)
        await page.navigate(composerFixture())
        await wait(page, `typeof window.composerSetMessages === 'function'`)
        await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(scheme)}`)
        await page.evaluate(`window.composerSetMessages([${JSON.stringify(assistant)}])`)
        await wait(page, `document.querySelectorAll('.transcript-md__code').length === 3`)
        expect(decodeString(await page.evaluate(`getComputedStyle(document.documentElement).getPropertyValue('--yc-plane-canvas').trim()`))).toBe(scheme === "dark" ? "#0d0e13" : "#f3f3f9")
        const colors = decodeRecord(await page.evaluate(`(() => {
          const card = document.querySelector('.transcript-md__code'), head = card.querySelector('.transcript-md__code-head')
          const spans = {}
          for (const kind of ['keyword', 'string', 'number', 'comment', 'type']) { const node = card.querySelector('.code-token--' + kind) ?? document.querySelector('.code-token--' + kind); if (node) spans[kind] = getComputedStyle(node).color }
          return { card: getComputedStyle(card).backgroundColor, head: getComputedStyle(head).backgroundColor, code: getComputedStyle(card.querySelector('pre code')).color, headInk: getComputedStyle(head).color, copy: getComputedStyle(head.querySelector('[data-action="copy"]')).color, spans }
        })()`))
        const card = decodeString(colors["card"])
        const spans = decodeRecord(colors["spans"])
        expect(Object.keys(spans).sort(), scheme).toEqual(["comment", "keyword", "number", "string", "type"])
        for (const [kind, color] of Object.entries(spans)) expect(contrast(decodeString(color), card), `${scheme} ${kind} on card`).toBeGreaterThanOrEqual(4.5)
        expect(contrast(decodeString(colors["code"]), card), `${scheme} code ink`).toBeGreaterThanOrEqual(4.5)
        for (const key of ["headInk", "copy"]) expect(contrast(decodeString(colors[key]), decodeString(colors["head"])), `${scheme} ${key}`).toBeGreaterThanOrEqual(4.5)
        expect(decodeString(colors["card"]), scheme).not.toBe(decodeString(colors["head"]))
        console.log(`code card ${scheme}: ${Object.entries(spans).map(([kind, color]) => `${kind} ${contrast(decodeString(color), card).toFixed(2)}`).join(", ")}, ink ${contrast(decodeString(colors["code"]), card).toFixed(2)}`)
      }
    } finally { await page.close() }
  }, 240_000)
})

describe("F06 held acknowledgements keep the draft typed after the send", () => {
  const scope = ".composer-resident:not([inert])"
  const field = `document.querySelector('${scope} textarea')`
  const prompts = (page: Page) => page.evaluate(`window.remoteOperationReport().operations['session.prompt'] ?? 0`, decodeNumber)
  const bubbles = (page: Page) => page.evaluate(`[...document.querySelectorAll('.transcript-message')].filter(node => node.textContent.includes('Prompt A')).length`, decodeNumber)
  const sendA = async (page: Page, controls = false) => {
    await page.setViewport(1440, 900)
    await page.navigate(controls ? `${origin}/verify/remote.html?view=chat&team=two&promptOutcome=hold` : shell("&promptOutcome=hold"))
    await wait(page, `${field} && !${field}.disabled`)
    await click(page, `${scope} textarea`)
    await page.evaluate(`window.sentField = ${field}`)
    await type(page, "Prompt A")
    await page.pressKey("Enter", "Enter", 13, "\r")
    await wait(page, `window.remoteOperationReport().operations['session.prompt'] === 1 && ${field}.value === ''`)
  }
  const holds = (page: Page, value: string, from: number, to: number, focused = true) => page.evaluate(`${field} === window.sentField && ${field}.value === ${JSON.stringify(value)} && ${field}.selectionStart === ${from} && ${field}.selectionEnd === ${to} && (document.activeElement === ${field} || ${!focused})`)
  const disconnect = async (page: Page) => {
    await page.evaluate(`[...document.querySelectorAll('.fixture__controls button')].find(button => button.textContent.includes('disconnect and reconnect')).click()`)
    await Bun.sleep(900)
    await wait(page, `${field} && !${field}.disabled`)
  }

  for (const outcome of ["ok", "failed"] as const) test(`a ${outcome === "ok" ? "late acknowledgement" : "late rejection"} after a disconnect and reconnect leaves the newer draft and its selection and sends nothing twice`, async () => {
    const page = await browser!.openPage()
    try {
      await sendA(page, true)
      await type(page, "Draft B notes")
      await page.evaluate(`${field}.focus(); ${field}.setSelectionRange(2, 7)`)
      await disconnect(page)
      expect(await holds(page, "Draft B notes", 2, 7), "after the reconnect").toBe(true)
      await page.evaluate(`window.remoteReleasePrompt(${JSON.stringify(outcome)})`)
      await Bun.sleep(300)
      expect(await holds(page, "Draft B notes", 2, 7), "after the acknowledgement").toBe(true)
      expect(await prompts(page)).toBe(1)
      expect(await bubbles(page)).toBeLessThanOrEqual(1)
    } finally { await page.close() }
  }, 240_000)

  for (const outcome of ["ok", "failed"] as const) test(`a ${outcome === "ok" ? "acknowledgement" : "rejection"} that settles while another Session is open leaves each Session's draft and selection as typed and sends nothing twice`, async () => {
    const page = await browser!.openPage()
    try {
      await sendA(page)
      await type(page, "Draft B notes")
      await page.evaluate(`${field}.focus(); ${field}.setSelectionRange(2, 7)`)
      const origin = decodeString(await page.evaluate(`location.search`))
      await openSessionsSheet(page)
      await click(page, '.overlay--sessions-sheet [data-session-id="ses_running"]')
      await wait(page, `document.querySelector('.overlay--sessions-sheet') === null && location.search.includes('ses_running')`)
      await wait(page, `${field} && !${field}.disabled && ${field}.value === ''`)
      expect(decodeString(await page.evaluate(`${field}.value`))).toBe("")
      await click(page, `${scope} textarea`)
      await type(page, "Other draft")
      await page.evaluate(`${field}.setSelectionRange(1, 4)`)
      await page.evaluate(`window.remoteReleasePrompt(${JSON.stringify(outcome)})`)
      await Bun.sleep(300)
      expect(await page.evaluate(`${field}.value === 'Other draft' && ${field}.selectionStart === 1 && ${field}.selectionEnd === 4`), "the open Session").toBe(true)
      await page.evaluate(`history.back()`)
      await wait(page, `location.search === ${JSON.stringify(origin)} && ${field} === window.sentField`)
      expect(decodeRecord(await page.evaluate(`({ same: ${field} === window.sentField, value: ${field}.value, from: ${field}.selectionStart, to: ${field}.selectionEnd })`))).toEqual({ same: true, value: "Draft B notes", from: 2, to: 7 })
      expect(await prompts(page)).toBe(1)
      expect(await bubbles(page)).toBeLessThanOrEqual(1)
    } finally { await page.close() }
  }, 240_000)

  test("switching to another Session and straight back before it settles restores the first Session's draft, selection direction and sends nothing twice", async () => {
    const page = await browser!.openPage()
    try {
      await sendA(page)
      await type(page, "Draft B notes")
      await page.evaluate(`${field}.focus(); ${field}.setSelectionRange(2, 7, 'backward')`)
      const origin = decodeString(await page.evaluate(`location.search`))
      await openSessionsSheet(page)
      await click(page, '.overlay--sessions-sheet [data-session-id="ses_running"]')
      await page.evaluate(`history.back()`)
      await page.evaluate(`window.remoteReleasePrompt("ok")`)
      await wait(page, `location.search === ${JSON.stringify(origin)} && ${field}.value === 'Draft B notes'`)
      await Bun.sleep(300)
      expect(decodeRecord(await page.evaluate(`({ value: ${field}.value, from: ${field}.selectionStart, to: ${field}.selectionEnd, direction: ${field}.selectionDirection })`))).toEqual({ value: "Draft B notes", from: 2, to: 7, direction: "backward" })
      expect(await prompts(page)).toBe(1)
      expect(await bubbles(page)).toBeLessThanOrEqual(1)
    } finally { await page.close() }
  }, 240_000)

  for (const [name, caret] of [["a collapsed caret in the middle", 3], ["a collapsed caret at the end", 8], ["a collapsed caret at the start", 0]] as const) test(`${name} survives an acknowledgement of A after the draft was edited back to exactly A's text`, async () => {
    const page = await browser!.openPage()
    try {
      await sendA(page)
      await type(page, "Prompt AX")
      await page.pressKey("Backspace", "Backspace", 8)
      expect(decodeString(await page.evaluate(`${field}.value`))).toBe("Prompt A")
      await page.evaluate(`${field}.setSelectionRange(${caret}, ${caret})`)
      await page.evaluate(`window.remoteReleasePrompt("ok")`)
      await wait(page, `document.querySelectorAll('.transcript-message__receipt[aria-label="Sending"]').length === 0`)
      expect(decodeRecord(await page.evaluate(`({ same: ${field} === window.sentField, value: ${field}.value, from: ${field}.selectionStart, to: ${field}.selectionEnd, focused: document.activeElement === ${field} })`))).toEqual({ same: true, value: "Prompt A", from: caret, to: caret, focused: true })
      expect(await prompts(page)).toBe(1)
      expect(await bubbles(page)).toBeLessThanOrEqual(1)
    } finally { await page.close() }
  }, 240_000)
})

test("meeting shortcuts align to the trigger and Escape restores focus", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/composer-fixture.html`)
    const button = '[aria-label="Meeting or Live Control"].composer-shortcut'
    await wait(page, `document.querySelector('${button}')?.offsetWidth`)
    await click(page, button)
    await wait(page, `document.querySelector('.composer-shortcuts:popover-open')?.getAnimations().length === 0`)
    const bounds = await page.evaluate(`(() => {
      const trigger = document.querySelector('${button}').getBoundingClientRect()
      const menu = document.querySelector('.composer-shortcuts:popover-open').getBoundingClientRect()
      return [Math.round(menu.width), Math.round(menu.height), Math.round(menu.x + menu.width / 2 - trigger.x - trigger.width / 2)]
    })()`, decodeArray(decodeNumber))
    await page.pressEscape()
    expect(await page.evaluate(`document.activeElement.matches('${button}')`, decodeBoolean)).toBe(true)
    expect(bounds).toEqual([207, 137, 0])
  } finally { await page.close() }
}, 240_000)

test("profile and effort opens the Session settings without changing the draft or sending", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/composer-fixture.html`)
    await wait(page, `!!document.querySelector('.composer__actions .model-control__trigger:not(:disabled)')`)
    await page.evaluate(`window.composerSetDraft('ses_fixture', 'keep me'); window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 77 }))`)
    expect(await page.evaluate(`document.activeElement.matches('.model-control__switch')`, decodeBoolean)).toBe(true)
    await page.pressEscape()
    expect(await page.evaluate(`document.activeElement.matches('.composer__actions .model-control__trigger') && document.querySelector('.composer__input').value === 'keep me' && window.composerRequests().length === 0`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 240_000)

test("the model cursor survives catalog reorder and never applies a replacement row", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/composer-fixture.html`)
    await wait(page, `!!document.querySelector('.composer__actions .model-control__trigger:not(:disabled)')`)
    await page.evaluate(`document.querySelector('.composer__actions .model-control__trigger').click()`)
    await page.pressKey("ArrowDown", "ArrowDown", 40)
    const active = `document.getElementById(document.activeElement.getAttribute('aria-activedescendant'))?.getAttribute('aria-label')`
    expect(await page.evaluate(active, decodeString)).toContain("gpt-6-lite")
    await page.evaluate(`window.composerCatalogOrder()`)
    expect(await page.evaluate(active, decodeString)).toContain("gpt-6-lite")
    await page.evaluate(`window.composerCatalogOrder('gpt-6-lite')`)
    await page.pressKey("Enter", "Enter", 13)
    expect(await page.evaluate(`document.activeElement.matches('[aria-label="Search models"]') && !document.activeElement.hasAttribute('aria-activedescendant')`, decodeBoolean)).toBe(true)
    await page.pressKey("ArrowDown", "ArrowDown", 40)
    await page.pressKey("Enter", "Enter", 13)
    expect(await page.evaluate(`document.activeElement.matches('.composer__actions .model-control__trigger')`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 240_000)

async function openCustomModel(page: Page) {
  await page.navigate(`${origin}/verify/composer-fixture.html`)
  await wait(page, `!!document.querySelector('.composer__actions .model-control__trigger:not(:disabled)')`)
  await page.evaluate(`window.composerSetDraft('ses_fixture', 'keep me'); document.querySelector('.composer__actions .model-control__trigger').click()`)
  await wait(page, `!!document.querySelector('.model-control__custom')`)
  await page.evaluate(`document.querySelector('.model-control__custom').click()`)
  await wait(page, `document.activeElement?.matches('.model-control__custom-form input[name="provider"]')`)
}

const typeCustomModel = (provider: string, model: string) => `(() => { const form = document.querySelector('.model-control__custom-form'); form.elements.namedItem('provider').value = ${JSON.stringify(provider)}; form.elements.namedItem('model').value = ${JSON.stringify(model)}; form.querySelector('button[type="submit"]').click() })()`
const sentModels = `JSON.stringify(window.composerModelSwitches())`

test("a custom provider and model name are sent exactly as typed", async () => {
  const page = await browser!.openPage()
  try {
    await openCustomModel(page)
    await page.evaluate(typeCustomModel("Local-Lab ", "My.Model:70B "))
    await wait(page, `!document.querySelector('.model-control__custom-form')`)
    expect(await page.evaluate(sentModels, decodeString)).toBe(JSON.stringify([{ providerID: "Local-Lab ", id: "My.Model:70B " }]))
  } finally { await page.close() }
}, 240_000)

test("a refused custom model shows the runtime message and keeps the entry and the draft", async () => {
  const page = await browser!.openPage()
  try {
    await openCustomModel(page)
    await page.evaluate(`window.composerModelReply(false, 'Model local/nope is not available')`)
    await page.evaluate(typeCustomModel("local", "nope"))
    await wait(page, `document.querySelector('.model-control__custom-form [role="alert"]')?.textContent === 'Model local/nope is not available'`)
    expect(await page.evaluate(`(() => { const form = document.querySelector('.model-control__custom-form'); return [form.elements.namedItem('provider').value, form.elements.namedItem('model').value, document.querySelector('.composer__input').value].join('|') })()`, decodeString)).toBe("local|nope|keep me")
  } finally { await page.close() }
}, 240_000)

test("an empty or blank custom model field sends nothing", async () => {
  const page = await browser!.openPage()
  try {
    await openCustomModel(page)
    for (const [provider, model] of [["", "nope"], ["local", ""], ["   ", "nope"], ["local", "   "]] as const) await page.evaluate(typeCustomModel(provider, model))
    expect(await page.evaluate(sentModels, decodeString)).toBe("[]")
    expect(await page.evaluate(`!!document.querySelector('.model-control__custom-form')`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 240_000)

test("a second press while a custom model is being sent sends nothing", async () => {
  const page = await browser!.openPage()
  try {
    await openCustomModel(page)
    await page.evaluate(`window.composerModelReply(true)`)
    await page.evaluate(typeCustomModel("local", "slow"))
    await wait(page, `document.querySelector('.model-control__custom-form button[type="submit"]')?.disabled === true`)
    await page.evaluate(`(() => { const form = document.querySelector('.model-control__custom-form'); form.querySelector('button[type="submit"]').click(); form.requestSubmit() })()`)
    expect(await page.evaluate(sentModels, decodeString)).toBe(JSON.stringify([{ providerID: "local", id: "slow" }]))
    await page.evaluate(`window.composerReleaseModel()`)
    await wait(page, `!document.querySelector('.model-control__custom-form')`)
  } finally { await page.close() }
}, 240_000)

test("manage retains rename text and does not retarget a missing move destination", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/composer-fixture.html?manage`)
    await wait(page, `!!document.querySelector('[aria-label="Manage Fixture"]')`)
    await page.evaluate(`window.composerWorkspaceList(true); document.querySelector('[aria-label="Manage Fixture"]').click()`)
    await wait(page, `!!document.querySelector('.session-actions__input')`)
    await page.evaluate(`(() => {
      const name = document.querySelector('.session-actions__input'), select = document.querySelector('.session-actions__select')
      name.value = 'not saved'; name.dispatchEvent(new Event('input', { bubbles: true }))
      select.value = 'work_two'; select.dispatchEvent(new Event('change', { bubbles: true }))
      window.composerWorkspaceList(false)
    })()`)
    expect(await page.evaluate(`document.querySelector('.session-actions__input').value`, decodeString)).toBe("not saved")
    expect(await page.evaluate(`document.querySelector('.session-actions__select').value === '' && document.querySelector('.session-actions__select + button').disabled`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 240_000)

test("a vanished optional repository cannot silently convert a draft to standalone", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/composer-fixture.html?repositoryOptional=1`)
    await wait(page, `!!document.querySelector('.landing-workspaces button')`)
    await page.evaluate(`document.querySelector('.landing-workspaces button').click(); window.composerForgetRepository()`)
    await wait(page, `document.querySelectorAll('.landing-workspaces button').length === 1`)
    expect(await page.evaluate(`document.querySelector('.new-session-composer .mini-composer__send').disabled`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 240_000)

test("prompt map opens on a narrow screen and dismisses without changing the reading position", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(375, 812)
    await page.navigate(`${origin}/verify/transcript.html?navigation=1`)
    await wait(page, `!!document.querySelector('.transcript-navigation__tick')`)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 78 }))`)
    expect(await page.evaluate(`document.activeElement.matches('.transcript-navigation__tick') && document.activeElement.getBoundingClientRect().right <= innerWidth`, decodeBoolean)).toBe(true)
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('.transcript-navigation__rail').offsetWidth`, decodeNumber)).toBe(0)
  } finally { await page.close() }
}, 240_000)

for (const [screen, selector] of [[79, '[data-call-id="call_2"] .transcript-tool__toggle'], [80, '[data-outcome="injected"] .transcript-notice__toggle']] as const) {
  test(`session tool ${screen} opens its exact source without toggling unrelated rows`, async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(`${origin}/verify/transcript.html?sessionTools=1`)
      await wait(page, `!!document.querySelector('${selector}')`)
      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: ${screen} }))`)
      expect(await page.evaluate(`document.activeElement.matches('${selector}') && document.activeElement.getAttribute('aria-expanded') === 'true'`, decodeBoolean)).toBe(true)
      expect(await page.evaluate(`document.querySelector('[data-decision="recover"] .transcript-notice__toggle').getAttribute('aria-expanded')`, decodeString)).toBe("false")
    } finally { await page.close() }
  }, 240_000)
}

test("session tool jump reveals a resident receipt outside the rendered window", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/transcript.html?sessionTools=1&olderTools=1`)
    await wait(page, `!!document.querySelector('[data-message-id="later_answer_49"]') && !document.querySelector('[data-message-id="receipt"]')`)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 80 }))`)
    expect(await page.evaluate(`document.activeElement.closest('[data-message-id]')?.dataset.messageId === 'receipt' && document.activeElement.getAttribute('aria-expanded') === 'true'`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 240_000)

test("session goal updates only the active objective and keeps an unsent message", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/composer-fixture.html`)
    await wait(page, `!!document.querySelector('.session-status__goal-trigger')`)
    await page.evaluate(`window.composerSetDraft('ses_fixture', 'unsent'); window.composerSetStatus('goal'); window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 76 }))`)
    expect(await page.evaluate(`document.querySelector('#session-status-goal')?.value`)).toBe("Finish task")
    await page.evaluate(`(() => {
      const goal = document.querySelector('#session-status-goal')
      goal.value = 'Review the runtime'; goal.dispatchEvent(new Event('input', { bubbles: true }))
      goal.form.requestSubmit()
    })()`)
    expect(await page.evaluate(`window.composerRequests()`)).toEqual([{ operation: "session.autonomy.set", input: { goal: "Review the runtime" } }])
    expect(await page.evaluate(`document.querySelector('.composer__input').value`, decodeString)).toBe("unsent")
  } finally { await page.close() }
}, 240_000)

test("pending tray copies text without withdrawing or sending the queued original", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(shell("&queued=0"))
    await wait(page, `typeof window.remoteSetPendingInputs === 'function' && !!document.querySelector('.composer-resident .composer__input')`)
    await page.evaluate(`window.remoteSetPendingInputs([{ id: 'msg_q', sessionID: 'ses_fixture', admittedSeq: 2, timeCreated: 2, type: 'user', delivery: 'queue', data: { text: 'queued' } }]).then(() => true)`)
    await wait(page, `!!document.querySelector('.pending-tray__toggle')`)
    await page.evaluate(`document.querySelector('.pending-tray__toggle').click()`)
    expect(await page.evaluate(`!!document.querySelector('.pending-tray [aria-label="Copy to composer"]')`, decodeBoolean)).toBe(true)
    await page.evaluate(`document.querySelector('.pending-tray [aria-label="Copy to composer"]').click()`)
    expect(await page.evaluate(`window.remotePendingOperations`)).toEqual([])
    expect(await page.evaluate(`document.querySelector('.composer-resident .composer__input').value`, decodeString)).toBe("queued")
    expect(await page.evaluate(`document.querySelectorAll('.pending-tray__item').length`, decodeNumber)).toBe(1)
  } finally { await page.close() }
}, 240_000)

test("prompt map shows turn actions only for its focused row and never forks through navigation", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/transcript.html?navigation=1`)
    await wait(page, `!!document.querySelector('.transcript-navigation__tick')`)
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-screen', { detail: 78 }))`)
    expect(await page.evaluate(`document.activeElement.parentElement.querySelector('[aria-label="Copy prompt"]')?.disabled`, decodeBoolean)).toBe(false)
    expect(await page.evaluate(`document.activeElement.parentElement.querySelector('[aria-label="Fork at prompt"]')?.disabled`, decodeBoolean)).toBe(true)
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('.transcript-navigation__map-actions') === null`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 240_000)

test("a file picker opened for another Session cannot attach to the new draft", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/composer-fixture.html`)
    await wait(page, `!!document.querySelector('.mini-composer__mount .composer__file-input')`)
    await page.evaluate(`(() => {
      const file = document.querySelector('.mini-composer__mount .composer__file-input')
      file.addEventListener('click', event => event.preventDefault(), { once: true })
      file.click()
      window.composerSwitchSession()
      const transfer = new DataTransfer()
      transfer.items.add(new File(['first'], 'only-for-first.txt', { type: 'text/plain' }))
      file.files = transfer.files
      file.dispatchEvent(new Event('change', { bubbles: true }))
    })()`)
    await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`)
    expect(await page.evaluate(`document.querySelector('.mini-composer__mount .composer__attachment') === null && window.composerRequests().length === 0`, decodeBoolean)).toBe(true)
  } finally { await page.close() }
}, 240_000)

test("repository cursor follows the advertised id through refresh and ignores IME Enter", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`${origin}/verify/composer-fixture.html`)
    const repository = '.new-session-composer__repository [aria-label="Repository"]'
    await wait(page, `!!document.querySelector('${repository}:not(:disabled)')`)
    await page.evaluate(`document.querySelector('${repository}').click()`)
    await page.pressKey("ArrowDown", "ArrowDown", 40)
    await page.evaluate(`window.composerForgetRepository()`)
    await wait(page, `document.querySelectorAll('.landing-workspaces button').length === 1`)
    await page.evaluate(`document.querySelector('${repository}').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, isComposing: true }))`)
    expect(await page.evaluate(`document.querySelector('${repository}').getAttribute('aria-expanded')`, decodeString)).toBe("true")
    await page.evaluate(`document.querySelector('${repository}').focus()`)
    await page.pressKey("Enter", "Enter", 13)
    expect(await page.evaluate(`document.querySelector('.landing-workspaces button').getAttribute('aria-pressed')`, decodeString)).toBe("true")
  } finally { await page.close() }
}, 240_000)
