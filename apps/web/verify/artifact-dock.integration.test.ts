import { afterAll, beforeAll, expect, test } from "bun:test"
import { launchBrowser } from "./cdp"
import { freePort } from "./free-port"

const executable = process.env.YCODING_WEB_CHROME
if (!executable) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let port = 0
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    stdout: "ignore",
    stderr: "ignore",
  })
  for (
    let i = 0;
    i < 100 && !(await fetch(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`).then((response) => response.ok, () => false));
    i++
  ) {
    await Bun.sleep(100)
  }
  browser = await launchBrowser(executable, 1280, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

async function waitFor(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>, expression: string) {
  for (let i = 0; i < 100; i++) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(50)
  }
  throw new Error(`Timed out waiting for: ${expression}`)
}

async function pickLocalFile(
  page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>,
  scriptExpression: string,
) {
  await page.evaluate(`(() => {
    const input = document.querySelector('.artifact-dock input[type="file"]');
    if (!(input instanceof HTMLInputElement)) throw new Error('File input missing');
    const transfer = new DataTransfer();
    transfer.items.add(${scriptExpression});
    input.files = transfer.files;
    input.dispatchEvent(new Event('change', { bubbles: true }));
  })()`)
}

test("local CSV over 512 KiB keeps table rows clean without injecting truncation text into data", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)
    await pickLocalFile(
      page,
      `new File(['name,value\\n' + ('row,' + 'a'.repeat(200) + '\\n').repeat(2800)], 'huge.csv', { type: 'text/csv' })`,
    )
    await waitFor(page, `document.querySelector('.artifact-dock__viewer table') !== null`)
    const lastCellText = await page.evaluate(
      `document.querySelector('.artifact-dock__viewer table tr:last-child')?.textContent ?? ''`,
    )
    expect(String(lastCellText)).not.toContain("Showing the first 512 KB")
    const metaText = await page.evaluate(
      `document.querySelector('.artifact-dock__viewer-meta')?.textContent ?? ''`,
    )
    expect(String(metaText)).toContain("First 512 KB")
  } finally {
    await page.close()
  }
}, 30_000)

test("local binary HTML file with NUL bytes refuses inline preview and offers Download original", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)
    await pickLocalFile(
      page,
      `new File([new Uint8Array([60, 104, 49, 62, 0, 65, 66, 67])], 'corrupt.html', { type: 'text/html' })`,
    )
    await waitFor(page, `document.querySelector('.artifact-dock__viewer-alert') !== null`)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer iframe') === null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer-fallback a[download="corrupt.html"]') !== null`)).toBe(true)
  } finally {
    await page.close()
  }
}, 30_000)

test("local unplayable audio unmounts the broken player and shows the Download original fallback", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)
    await pickLocalFile(
      page,
      `new File([new Uint8Array([1, 2, 3, 4, 5])], 'broken.mp3', { type: 'audio/mpeg' })`,
    )
    await waitFor(page, `document.querySelector('.artifact-dock__viewer-alert') !== null`)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer audio') === null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer-fallback a[download="broken.mp3"]') !== null`)).toBe(true)
  } finally {
    await page.close()
  }
}, 30_000)

test("local broken image unmounts the broken img and shows the Download original fallback", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)
    await pickLocalFile(
      page,
      `new File([new Uint8Array([1, 2, 3, 4])], 'broken.png', { type: 'image/png' })`,
    )
    await waitFor(page, `document.querySelector('.artifact-dock__viewer-alert') !== null`)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer img') === null`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer-fallback a[download="broken.png"]') !== null`)).toBe(true)
  } finally {
    await page.close()
  }
}, 30_000)

test("local isolated HTML blocks scripts, supports Source toggle, expand, download, and revokes blob URLs on close", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)
    await page.evaluate(`(() => {
      window.__createdUrls = [];
      window.__revokedUrls = [];
      const origCreate = URL.createObjectURL.bind(URL);
      const origRevoke = URL.revokeObjectURL.bind(URL);
      URL.createObjectURL = (blob) => { const u = origCreate(blob); window.__createdUrls.push(u); return u; };
      URL.revokeObjectURL = (u) => { window.__revokedUrls.push(u); return origRevoke(u); };
    })()`)
    await pickLocalFile(
      page,
      `new File(['<!doctype html><h1>Hello</h1><script>parent.postMessage("pwn", "*")</script>'], 'safe.html', { type: 'text/html' })`,
    )
    await waitFor(page, `document.querySelector('.artifact-dock__viewer iframe') !== null`)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer iframe').getAttribute('sandbox')`)).toBe("")
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer [aria-label="Download original"]')?.getAttribute('download')`)).toBe("safe.html")
    await page.evaluate(`document.querySelector('.artifact-dock__viewer [aria-label="Full window"]').click()`)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer').getAttribute('data-expanded')`)).toBe("true")
    await page.evaluate(`document.querySelector('.artifact-dock__viewer-actions button').click()`)
    await waitFor(page, `document.querySelector('.artifact-dock__viewer pre') !== null`)
    await page.pressKey("Escape", "Escape", 27)
    await waitFor(page, `document.querySelector('.artifact-dock__viewer') === null`)
    const urlCounts = await page.evaluate(`({ created: window.__createdUrls.length, revoked: window.__revokedUrls.length })`)
    expect(urlCounts).toEqual({ created: 1, revoked: 1 })
  } finally {
    await page.close()
  }
}, 30_000)

test("local animated GIF renders inline and zoom button exposes zoom cursor state", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)
    const gifBase64 = "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7"
    await pickLocalFile(
      page,
      `new File([Uint8Array.from(atob('${gifBase64}'), (c) => c.charCodeAt(0))], 'anim.gif', { type: 'image/gif' })`,
    )
    await waitFor(page, `document.querySelector('.artifact-dock__viewer img')?.naturalWidth === 1`)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer-image').getAttribute('data-cursor')`)).toBe("zoom-in")
    await page.evaluate(`document.querySelector('.artifact-dock__viewer-image').click()`)
    expect(await page.evaluate(`document.querySelector('.artifact-dock__viewer-image').getAttribute('data-cursor')`)).toBe("action")
  } finally {
    await page.close()
  }
}, 30_000)

test("retained local files survive closing and reopening the panel within the same Session, stay isolated across Sessions, and release object URLs on close", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)
    await page.evaluate(`(() => {
      window.__createdUrls = [];
      window.__revokedUrls = [];
      const origCreate = URL.createObjectURL.bind(URL);
      const origRevoke = URL.revokeObjectURL.bind(URL);
      URL.createObjectURL = (blob) => { const u = origCreate(blob); window.__createdUrls.push(u); return u; };
      URL.revokeObjectURL = (u) => { window.__revokedUrls.push(u); return origRevoke(u); };
    })()`)
    await pickLocalFile(page, `new File(['notes'], 'retained.md', { type: 'text/markdown' })`)
    await waitFor(page, `document.querySelector('.artifact-dock__viewer') !== null`)
    await page.evaluate(`document.querySelector('[data-fixture-toggle-dock]').click()`)
    await waitFor(page, `document.querySelector('.artifact-dock') === null && document.querySelector('.artifact-dock__viewer') === null`)
    const afterClose = await page.evaluate(`({ created: window.__createdUrls.length, revoked: window.__revokedUrls.length })`)
    expect(afterClose).toEqual({ created: 1, revoked: 1 })

    await page.evaluate(`document.querySelector('[data-fixture-toggle-dock]').click()`)
    await waitFor(page, `document.querySelector('.artifact-dock') !== null`)
    expect(await page.evaluate(`document.body.textContent?.includes('retained.md') ?? false`)).toBe(true)
    expect(await page.evaluate(`document.body.textContent?.includes('Files stay with this Session while this tab is open.') ?? false`)).toBe(true)

    await page.evaluate(`document.querySelector('[data-fixture-session-b]').click()`)
    await waitFor(page, `!(document.querySelector('.artifact-dock')?.textContent?.includes('retained.md') ?? false)`)
    await page.evaluate(`document.querySelector('[data-fixture-session-a]').click()`)
    await waitFor(page, `document.querySelector('.artifact-dock')?.textContent?.includes('retained.md') ?? false`)
  } finally {
    await page.close()
  }
}, 30_000)
