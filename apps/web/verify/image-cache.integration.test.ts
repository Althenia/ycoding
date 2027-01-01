import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser, decodeNumber, type Page } from "./cdp"
import { imageFixture } from "./image-result-fixture"

const port = 4437
const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore", stderr: "ignore",
  })
  for (let attempt = 0; attempt < 80; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/transcript.html`).then((response) => response.ok, () => false)) {
      browser = await launchBrowser(executable, 1440, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Image cache fixture did not start")
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

async function wait(page: Pick<Page, "evaluate">, expression: string) {
  for (let attempt = 0; attempt < 250; attempt++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(50)
  }
  throw new Error(`Image cache consumer did not settle: ${expression}; ${await page.evaluate("document.body.innerText.slice(-2500)")}`)
}

test("eviction refetches an old source without replacing its mounted preview or open lightbox", async () => {
  for (const width of [390, 1440]) {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/transcript.html?images=1&imageCache=1`)
      await wait(page, `document.querySelector('[data-message-id="msg_image"] .transcript-image img')?.naturalWidth>0`)
      await page.evaluate(`(() => {
        window.preview=document.querySelector('[data-message-id="msg_image"] .transcript-image img');
        window.previewSource=window.preview.src;
        document.querySelector('[data-message-id="msg_image"] .transcript-image').click();
      })()`)
      await wait(page, `document.querySelector('.transcript-lightbox[open] img')?.naturalWidth>0`)
      await page.evaluate(`window.lightbox=document.querySelector('.transcript-lightbox img')`)
      const before = await page.evaluate(`window.imageFetchCount()`, decodeNumber)
      await page.evaluate(`window.imageUpdate('evict')`)
      expect(await page.evaluate(`window.imageFetchCount()`)).toBe(before + 1)
      expect(await page.evaluate(`({
        preview:window.preview===document.querySelector('[data-message-id="msg_image"] .transcript-image img'),
        lightbox:window.lightbox===document.querySelector('.transcript-lightbox[open] img'),
        source:window.preview.src===window.previewSource&&window.lightbox.src===window.previewSource,
        decoded:window.preview.naturalWidth>0&&window.lightbox.naturalWidth>0,
        unavailable:document.querySelector('[data-message-id="msg_image"] .transcript-image__unavailable')?.textContent.includes('screen.png')??false,
      })`)).toEqual({ preview: true, lightbox: true, source: true, decoded: true, unavailable: false })
      await page.pressEscape()
      await wait(page, `document.querySelector('.transcript-lightbox[open]')===null`)
      expect(await page.evaluate(`window.preview===document.querySelector('[data-message-id="msg_image"] .transcript-image img')&&window.preview.naturalWidth>0`)).toBe(true)
    } finally { await page.close() }
  }
}, 30_000)

test("downloads verified transcript file bytes with the original filename", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&images=1`)
    await wait(page, `document.querySelector('button[aria-label="Download notes.txt"]:not([disabled])') !== null`)
    await page.evaluate(`(() => {
      HTMLAnchorElement.prototype.click = function () {
        if (!this.download || !this.href.startsWith('blob:')) return
        const name = this.download
        fetch(this.href).then(async (response) => {
          window.downloaded = { name, text: await response.text(), type: response.headers.get('content-type') }
        })
      }
      document.querySelector('button[aria-label="Download notes.txt"]').click()
    })()`)
    await wait(page, `window.downloaded !== undefined`)
    expect(await page.evaluate(`window.downloaded`)).toEqual({ name: "notes.txt", type: "application/octet-stream", text: "A".repeat(512) })
  } finally { await page.close() }
}, 30_000)

const imageReads = `requestLog.filter(entry => entry.operation === 'session.attachment.read').length`
const imageActions = `.image-results :is([aria-label^="Download"], [aria-label^="Attach"], [aria-label^="Open image"]):not([disabled])`
const show = async (page: Page, mode: Parameters<typeof imageFixture>[0]) => {
  const fixture = await imageFixture(mode)
  await page.evaluate(`responseSnapshot(${JSON.stringify(fixture.messages)}, [], ${mode === "running"})`)
}
async function withImages(response: string, check: (page: Page) => Promise<void>) {
  const page = await browser!.openPage()
  try {
    await page.setReducedMotion(true)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=connected-evidence-1440&sessionView=focus&gates=none&generatedImage=${response}`)
    await wait(page, `window.responseSnapshot && document.querySelector('.composer-resident:not([inert]) .composer__input')`)
    await check(page)
    expect(await page.evaluate(`requestLog.filter(entry => ['session.prompt','session.attachment.upload','session.command','session.switchModel'].includes(entry.operation)).length`)).toBe(0)
  } finally { await page.close() }
}

test("subscription images: Stop interrupts the active step once and cancelled or malformed results never acquire bytes", async () => {
  await withImages("ok", async page => {
    await show(page, "running")
    await wait(page, `document.querySelector('.image-results button:not([disabled])')?.textContent.includes('Stop this step')`)
    expect(await page.evaluate(`document.querySelector('.image-results').textContent`)).toContain("Creating image")
    expect(await page.evaluate(`/private-|[0-9]+%/.test(document.querySelector('.image-results').textContent)`)).toBe(false)
    await page.evaluate(`(() => { const button = document.querySelector('.image-results button'); button.click(); button.click() })()`)
    await wait(page, `requestLog.some(entry => entry.operation === 'session.interrupt')`)
    expect(await page.evaluate(`requestLog.filter(entry => entry.operation === 'session.interrupt').map(entry => entry.input)`)).toEqual([{ signalOnly: true }])
    await show(page, "failed")
    await wait(page, `document.querySelector('.image-results')?.textContent.includes('Image cancelled')`)
    expect(await page.evaluate(`document.querySelector('${imageActions}') === null`)).toBe(true)
    await show(page, "invalid")
    await wait(page, `document.querySelector('.image-results')?.textContent.includes('Image result unavailable')`)
    expect(await page.evaluate(`document.querySelector('${imageActions}') === null && !document.body.innerHTML.includes('private-link')`)).toBe(true)
    expect(await page.evaluate(imageReads)).toBe(0)
  })
}, 60_000)

test("subscription images: corrupt bytes need explicit read retry, dimensions must match and reprojection keeps the open image", async () => {
  await withImages("corrupt", async page => {
    await show(page, "direct")
    await wait(page, `document.querySelector('.image-result .transcript-image__unavailable button')?.textContent.includes('Retry')`)
    expect(await page.evaluate(`document.querySelector('${imageActions}') === null`)).toBe(true)
    expect(await page.evaluate(imageReads)).toBe(1)
    await page.evaluate(`document.querySelector('.image-result .transcript-image__unavailable button').click()`)
    await wait(page, `document.querySelector('.image-result .transcript-image img')?.naturalWidth > 0`)
    await page.evaluate(`window.imageTrigger = document.querySelector('.image-result .transcript-image'); imageTrigger.click()`)
    await wait(page, `document.querySelector('.transcript-lightbox[open] img')?.naturalWidth === 512`)
    await show(page, "direct")
    expect(await page.evaluate(`imageTrigger === document.querySelector('.image-result .transcript-image') && !!document.querySelector('.transcript-lightbox[open]')`)).toBe(true)
    expect(await page.evaluate(imageReads)).toBe(2)
    await page.pressEscape()
    await show(page, "dimensions")
    await wait(page, `imageReleases() === 3 && document.querySelector('.image-result .transcript-image__unavailable button')`)
    expect(await page.evaluate(`document.querySelector('${imageActions}') === null`)).toBe(true)
  })
}, 60_000)

test("subscription images: replacement of a pending result releases the stale read without offering its image", async () => {
  await withImages("hold", async page => {
    await show(page, "direct")
    await wait(page, `${imageReads} === 1`)
    await show(page, "failed")
    await wait(page, `document.querySelector('.image-results')?.textContent.includes('Image cancelled')`)
    await page.evaluate(`releaseImage()`)
    await wait(page, `imageReleases() === 1`)
    expect(await page.evaluate(`document.querySelector('${imageActions}') === null`)).toBe(true)
    expect(await page.evaluate(imageReads)).toBe(1)
  })
}, 60_000)
