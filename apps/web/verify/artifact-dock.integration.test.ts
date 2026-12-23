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
}, 30_000)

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
    expect(await page.evaluate(`document.body.textContent?.includes('Files stay in this tab. Closing or reloading clears them.') ?? false`)).toBe(true)

    await page.evaluate(`document.querySelector('[data-fixture-session-b]').click()`)
    await waitFor(page, `!(document.querySelector('.artifact-dock')?.textContent?.includes('retained.md') ?? false)`)
    await page.evaluate(`document.querySelector('[data-fixture-session-a]').click()`)
    await waitFor(page, `document.querySelector('.artifact-dock')?.textContent?.includes('retained.md') ?? false`)
  } finally {
    await page.close()
  }
}, 30_000)

async function clickAt(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>, x: number, y: number) {
  await page.mouse("mouseMoved", x, y)
  await page.mouse("mousePressed", x, y)
  await page.mouse("mouseReleased", x, y)
}

async function centerOf(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>, elementExpr: string) {
  const point = await page.evaluate(`(() => {
    const el = ${elementExpr};
    if (!(el instanceof HTMLElement)) return null;
    const r = el.getBoundingClientRect();
    return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
  })()`) as { x: number; y: number } | null
  expect(point).not.toBeNull()
  return point!
}

test("auto-opened local preview restores focus to its exact row button on Escape", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)

    await page.evaluate(`(() => {
      const input = document.querySelector('.artifact-dock input[type="file"]');
      if (!(input instanceof HTMLInputElement)) throw new Error('File input missing');
      const transfer = new DataTransfer();
      transfer.items.add(new File(['Isolated task report output'], 'report.txt', { type: 'text/plain' }));
      transfer.items.add(new File(['# Artifact Notes\\n\\n- Verified'], 'notes.md', { type: 'text/markdown' }));
      input.files = transfer.files;
      input.dispatchEvent(new Event('change', { bubbles: true }));
    })()`)
    await waitFor(page, `document.querySelector('.artifact-dock__viewer[aria-label="Preview report.txt"] pre') !== null`)

    await page.pressEscape()
    await waitFor(page, `document.querySelector('.artifact-dock__viewer') === null`)
    const focusedReportRow = await page.evaluate(`(() => {
      const active = document.activeElement;
      const row = Array.from(document.querySelectorAll('.artifact-dock button.artifact-dock__row'))
        .find((el) => el.getAttribute('title') === 'report.txt');
      return active instanceof HTMLButtonElement && active === row;
    })()`)
    expect(focusedReportRow).toBe(true)
  } finally {
    await page.close()
  }
}, 30_000)

test("active #checkBar keeps Source and Rendered clickable via CDP pointer while absent #checkBar keeps full inset", async () => {
  const page = await browser!.openPage()
  try {
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)

    await page.evaluate(`document.querySelector('[data-fixture-toggle-review-bar]').click()`)
    await waitFor(page, `document.getElementById('checkBar') !== null`)

    await pickLocalFile(page, `new File(['# Artifact Notes\\n\\n- Verified'], 'notes.md', { type: 'text/markdown' })`)
    await waitFor(page, `document.querySelector('.artifact-dock__viewer[aria-label="Preview notes.md"] .artifact-dock__viewer-actions button') !== null`)

    const inspectActionButton = (label: string) => `(() => {
      const viewer = document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"]');
      const bar = document.getElementById('checkBar');
      if (!(viewer instanceof HTMLElement) || !(bar instanceof HTMLElement)) return null;
      const btn = Array.from(viewer.querySelectorAll('.artifact-dock__viewer-actions button'))
        .find((el) => el.textContent?.trim() === ${JSON.stringify(label)});
      if (!(btn instanceof HTMLButtonElement)) return null;
      const r = btn.getBoundingClientRect();
      const b = bar.getBoundingClientRect();
      const cx = r.left + r.width / 2;
      const cy = r.top + r.height / 2;
      const hitBtn = document.elementFromPoint(cx, cy);
      const hitBar = document.elementFromPoint(b.left + b.width / 2, b.top + b.height / 2);
      return {
        x: cx,
        y: cy,
        aboveBar: r.bottom <= b.top,
        hitIsButton: hitBtn === btn || btn.contains(hitBtn),
        barUnmasked: hitBar === bar || bar.contains(hitBar),
      };
    })()`

    const sourceState = await page.evaluate(inspectActionButton("Source")) as {
      x: number
      y: number
      aboveBar: boolean
      hitIsButton: boolean
      barUnmasked: boolean
    } | null
    expect(sourceState).not.toBeNull()
    expect({ aboveBar: sourceState!.aboveBar, hitIsButton: sourceState!.hitIsButton, barUnmasked: sourceState!.barUnmasked }).toEqual({
      aboveBar: true,
      hitIsButton: true,
      barUnmasked: true,
    })

    await clickAt(page, sourceState!.x, sourceState!.y)
    await waitFor(page, `document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"] pre')?.textContent?.includes('# Artifact Notes') ?? false`)

    const expandExpr = `document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"] [aria-label="Full window"]')`
    const expandPoint = await centerOf(page, expandExpr)
    await clickAt(page, expandPoint.x, expandPoint.y)
    await waitFor(page, `document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"]')?.getAttribute('data-expanded') === 'true'`)

    const renderedState = await page.evaluate(inspectActionButton("Rendered")) as {
      x: number
      y: number
      aboveBar: boolean
      hitIsButton: boolean
      barUnmasked: boolean
    } | null
    expect(renderedState).not.toBeNull()
    expect({ aboveBar: renderedState!.aboveBar, hitIsButton: renderedState!.hitIsButton, barUnmasked: renderedState!.barUnmasked }).toEqual({
      aboveBar: true,
      hitIsButton: true,
      barUnmasked: true,
    })

    await clickAt(page, renderedState!.x, renderedState!.y)
    await waitFor(page, `document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"] pre') === null`)

    await page.pressEscape()
    await waitFor(page, `document.querySelector('.artifact-dock__viewer') === null`)

    await page.evaluate(`document.querySelector('[data-fixture-toggle-review-bar]').click()`)
    await waitFor(page, `document.getElementById('checkBar') === null`)

    const notesRowExpr = `Array.from(document.querySelectorAll('.artifact-dock button.artifact-dock__row')).find((el) => el.getAttribute('title') === 'notes.md')`
    const notesPointNoBar = await centerOf(page, notesRowExpr)
    await clickAt(page, notesPointNoBar.x, notesPointNoBar.y)
    await waitFor(page, `document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"]') !== null`)
    const absentBarDefaultGap = await page.evaluate(`(() => {
      const viewer = document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"]');
      if (!(viewer instanceof HTMLElement)) return -1;
      return Math.round(window.innerHeight - viewer.getBoundingClientRect().bottom);
    })()`)
    expect(absentBarDefaultGap).toBe(12)

    const expandPointNoBar = await centerOf(page, expandExpr)
    await clickAt(page, expandPointNoBar.x, expandPointNoBar.y)
    await waitFor(page, `document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"]')?.getAttribute('data-expanded') === 'true'`)
    const absentBarExpandedGap = await page.evaluate(`(() => {
      const viewer = document.querySelector('section.artifact-dock__viewer[aria-label="Preview notes.md"]');
      if (!(viewer instanceof HTMLElement)) return -1;
      return Math.round(window.innerHeight - viewer.getBoundingClientRect().bottom);
    })()`)
    expect(absentBarExpandedGap).toBe(0)
  } finally {
    await page.close()
  }
}, 30_000)

test("closing a local preview after using its controls across viewport widths returns focus to its row", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(1363, 936)
    await page.navigate(`http://127.0.0.1:${port}/verify/artifact-dock-fixture.html`)
    await waitFor(page, `document.querySelector('.artifact-dock input[type="file"]') !== null`)
    await pickLocalFile(page, `new File(['# Artifact Notes'], 'notes.md', { type: 'text/markdown' })`)
    await waitFor(page, `document.querySelector('.artifact-dock__viewer') !== null`)
    await page.pressEscape()
    await waitFor(page, `document.querySelector('.artifact-dock__viewer') === null`)
    const pointerClick = async (element: string) => {
      const box = await page.evaluate(`(() => { const target = ${element}; target.scrollIntoView({ block: "center" }); const rect = target.getBoundingClientRect(); return [rect.left + rect.width / 2, rect.top + rect.height / 2] })()`) as [number, number]
      await page.mouse("mouseMoved", box[0], box[1])
      await page.mouse("mousePressed", box[0], box[1])
      await page.mouse("mouseReleased", box[0], box[1])
    }
    const row = `[...document.querySelectorAll('.artifact-dock button.artifact-dock__row')].find(element => element.querySelector('.artifact-dock__row-label')?.textContent === 'notes.md')`
    const control = (name: string) => `[...document.querySelectorAll('.artifact-dock__viewer button')].find(element => element.getAttribute('aria-label') === '${name}' || element.textContent.trim() === '${name}')`
    await pointerClick(row)
    await waitFor(page, `${control("Source")} !== undefined`)
    await pointerClick(control("Source"))
    await pointerClick(control("Full window"))
    await waitFor(page, `document.querySelector('.artifact-dock__viewer').dataset.expanded === 'true'`)
    await pointerClick(control("Full window"))
    for (const [width, height] of [[950, 816], [375, 812], [1363, 936]] as const) await page.setViewport(width, height)
    await page.pressEscape()
    await waitFor(page, `document.querySelector('.artifact-dock__viewer') === null`)
    await waitFor(page, `document.activeElement === ${row}`)
  } finally {
    await page.close()
  }
}, 30_000)
