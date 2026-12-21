import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"
import { freePort } from "./free-port"

let port = 0
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bun", "run", "dev", "--", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 100; attempt++) {
    const ok = await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((result) => result.ok, () => false)
    if (ok) {
      browser = await launchBrowser(browserPath, 1440, 900)
      const warmup = await browser.openPage()
      try {
        await warmup.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=workspaces`)
        await until(warmup, `!!document.querySelector('.workspaces-page')`, 42_000)
      } finally {
        await warmup.close()
      }
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Workspaces fixture did not start")
}, 55_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

async function until(page: Page, expression: string, timeout = 8_000) {
  const deadline = performance.now() + timeout
  while (performance.now() < deadline) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(40)
  }
  const surface = await page.evaluate(`document.querySelector('.app')?.className ?? 'no app'`, decodeString)
  throw new Error(`Workspaces did not settle: ${expression} (${surface})`)
}

async function capture(page: Page, name: string) {
  const dir = process.env.YCODING_WEB_CAPTURE_DIR
  if (!dir) return
  await Bun.sleep(120)
  await Bun.write(`${dir}/${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}

async function openWorkspaces(width: number, height: number, theme: "dark" | "light") {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  if (width < 768) await page.setCoarsePointer(true)
  const scenarioWidth = width < 768 ? 390 : width < 1024 ? 768 : 1440
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=workspace-directory-${scenarioWidth}&theme=${theme}`)
  await until(page, `!!document.querySelector('.workspaces-page')`)
  await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}; document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
  await until(page, `document.querySelectorAll('.workspaces-page .workspace-nav__item').length > 0`)
  return page
}

test("Workspaces keyboard selection respects the filtered catalog and a zero-match search exposes no stale actions", async () => {
  const page = await openWorkspaces(1440, 900, "dark")
  try {
    await page.evaluate(`(() => {
      const button = document.querySelector('.workspace-nav__inspect')
      button.focus()
      button.dispatchEvent(new KeyboardEvent('keydown', {key: 'End', bubbles: true, cancelable: true}))
    })()`)
    expect(await page.evaluate(`document.activeElement === [...document.querySelectorAll('.workspace-nav__inspect')].at(-1)`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-current')`, decodeString)).toBe("true")
    expect(await page.evaluate(`document.querySelector('.workspaces-row__status').textContent`, decodeString)).toContain("Registered")
    await page.evaluate(`(() => {
      const input = document.querySelector('input[aria-label="Filter workspaces"]')
      input.value = 'does-not-match-any-root'
      input.dispatchEvent(new InputEvent('input', {bubbles: true}))
    })()`)
    expect(await page.evaluate(`!document.querySelector('.workspaces-detail')`, decodeBoolean)).toBe(true)
    expect((await mutations(page, "workspace.open")).length).toBe(0)
  } finally {
    await page.close()
  }
}, 30_000)

test("long Workspaces labels and paths stay inside their rail rows at enlarged text", async () => {
  const page = await browser!.openPage()
  try {
    await page.setViewport(834, 950)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=workspaces&workspaces=many`)
    await until(page, `document.querySelector('.workspaces-rail')?.textContent.includes('llama-cpp-proxy-with-a-long-repository-name')`, 42_000)
    await page.evaluate(`(() => { const root = document.documentElement; for (const name of ['--yc-size-2xs', '--yc-size-xs', '--yc-size-sm']) root.style.setProperty(name, parseFloat(getComputedStyle(root).getPropertyValue(name)) * 1.5 + 'px'); return document.fonts.ready.then(() => true) })()`)
    expect(await page.evaluate(`(() => {
      const rail = document.querySelector('.workspaces-rail').getBoundingClientRect()
      return [...document.querySelectorAll('.workspace-nav__inspect strong, .workspace-nav__inspect .project-meta')].every(node => {
        const row = node.closest('button').getBoundingClientRect(), range = document.createRange()
        range.selectNodeContents(node)
        return [...range.getClientRects()].every(rect => rect.left >= rail.left - 1 && rect.right <= rail.right + 1 && rect.bottom <= row.bottom + 1)
      })
    })()`)).toBe(true)
  } finally { await page.close() }
}, 55_000)

const mutations = (page: Page, operation: string) =>
  page.evaluate(
    `window.remoteMutationReport().filter(x => x.operation === ${JSON.stringify(operation)})`,
    decodeArray((value: unknown) => {
      const record = decodeRecord(value)
      return { ...record, input: decodeRecord(record["input"]) }
    }),
  )

describe("Workspaces responsive redesign and arbitrary remote/local path picker", () => {
  test("desktop (1440x900) renders two-pane master-detail with inline explorer, never opens a bottom sheet, and centers the path picker modal", async () => {
    for (const theme of ["dark", "light"] as const) {
      const page = await openWorkspaces(1440, 900, theme)
      try {
        await until(page, `document.querySelectorAll('.workspaces-detail .path-picker__row').length > 0`)
        const layout = await page.evaluate(
          `(() => {
            const rail = document.querySelector('.workspaces-rail').getBoundingClientRect()
            const detail = document.querySelector('.workspaces-detail').getBoundingClientRect()
            return {
              sideBySide: rail.right < detail.left && rail.width >= 260 && detail.width >= 400,
              hasBottomSheet: document.querySelector('.overlay--workspace-details') !== null,
              overflow: document.documentElement.scrollWidth > innerWidth,
            }
          })()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return {
              sideBySide: decodeBoolean(record["sideBySide"]),
              hasBottomSheet: decodeBoolean(record["hasBottomSheet"]),
              overflow: decodeBoolean(record["overflow"]),
            }
          },
        )
        expect(layout).toEqual({ sideBySide: true, hasBottomSheet: false, overflow: false })
        await capture(page, `workspaces-1440-${theme}`)

        await page.evaluate(`document.querySelectorAll('.workspaces-page .workspace-nav__inspect')[1]?.click()`)
        expect(await page.evaluate(`document.querySelector('.overlay--workspace-details') === null`)).toBe(true)

        await page.evaluate(`[...document.querySelectorAll('button')].find(b => b.textContent.trim() === 'Open folder…').click()`)
        await until(page, `document.querySelectorAll('.overlay--path-picker .path-picker__row').length > 0`)
        const pickerGeometry = await page.evaluate(
          `(() => {
            const surface = document.querySelector('.overlay--path-picker .overlay__surface').getBoundingClientRect()
            const handleVisible = getComputedStyle(document.querySelector('.overlay--path-picker .path-picker__handle')).display !== 'none'
            return {
              centered: surface.left > 100 && surface.right < innerWidth - 100 && surface.bottom < innerHeight - 20,
              handleVisible,
              overflow: document.documentElement.scrollWidth > innerWidth,
            }
          })()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return {
              centered: decodeBoolean(record["centered"]),
              handleVisible: decodeBoolean(record["handleVisible"]),
              overflow: decodeBoolean(record["overflow"]),
            }
          },
        )
        expect(pickerGeometry).toEqual({ centered: true, handleVisible: false, overflow: false })
        await capture(page, `path-picker-1440-${theme}`)

        if (theme === "dark") {
          await page.evaluate(`[...document.querySelectorAll('.overlay--path-picker button')].find(b => b.textContent.trim() === 'New folder').click()`)
          await until(page, `!!document.querySelector('.overlay--path-picker input[aria-label="New folder name"]')`)
          await page.evaluate(`(() => { const input = document.querySelector('.overlay--path-picker input[aria-label="New folder name"]'); input.value = 'scratch-pad'; input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
          await page.evaluate(`[...document.querySelectorAll('.overlay--path-picker button')].find(b => b.textContent.trim() === 'Create').click()`)
          await until(page, `window.remoteMutationReport().some(x => x.operation === 'workspace.open' && x.input.name === 'scratch-pad')`)
          const opened = await mutations(page, "workspace.open")
          expect(opened.some((entry) => entry.input["name"] === "scratch-pad")).toBe(true)
          await page.evaluate(`[...document.querySelectorAll('.overlay--path-picker footer button')].find(b => b.textContent.trim() === 'Open folder').click()`)
          await until(page, `document.querySelector('.overlay--path-picker') === null`)
          expect(await page.evaluate(`document.querySelector('.workspaces-detail__path')?.textContent ?? ''`, decodeString)).toContain("scratch-pad")
        }
      } finally {
        await page.close()
      }
    }
  }, 45_000)

  test("tablet (834x1024) uses an adaptive split layout with zero overflow", async () => {
    for (const theme of ["dark", "light"] as const) {
      const page = await openWorkspaces(834, 1024, theme)
      try {
        await until(page, `document.querySelectorAll('.workspaces-detail .path-picker__row').length > 0`)
        const layout = await page.evaluate(
          `(() => {
            const rail = document.querySelector('.workspaces-rail').getBoundingClientRect()
            const detail = document.querySelector('.workspaces-detail').getBoundingClientRect()
            return {
              sideBySide: rail.right < detail.left && rail.width >= 200 && detail.width >= 300,
              overflow: document.documentElement.scrollWidth > innerWidth,
            }
          })()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return { sideBySide: decodeBoolean(record["sideBySide"]), overflow: decodeBoolean(record["overflow"]) }
          },
        )
        expect(layout).toEqual({ sideBySide: true, overflow: false })
        await capture(page, `workspaces-834-${theme}`)
      } finally {
        await page.close()
      }
    }
  }, 30_000)

  test("mobile (390x844) renders single-column rail and opens a touch bottom sheet on workspace tap", async () => {
    for (const theme of ["dark", "light"] as const) {
      const page = await openWorkspaces(390, 844, theme)
      try {
        const before = await page.evaluate(
          `(() => ({
            detailHidden: getComputedStyle(document.querySelector('.workspaces-detail')).display === 'none',
            overflow: document.documentElement.scrollWidth > innerWidth,
          }))()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return { detailHidden: decodeBoolean(record["detailHidden"]), overflow: decodeBoolean(record["overflow"]) }
          },
        )
        expect(before).toEqual({ detailHidden: true, overflow: false })
        await capture(page, `workspaces-390-${theme}`)

        await page.evaluate(`document.querySelector('.workspaces-page .workspace-nav__inspect').click()`)
        await until(page, `(() => { const s = document.querySelector('.overlay--workspace-details .overlay__surface'); return s !== null && Math.abs(s.getBoundingClientRect().bottom - innerHeight) <= 2 })()`)
        const sheet = await page.evaluate(
          `(() => {
            const surface = document.querySelector('.overlay--workspace-details .overlay__surface').getBoundingClientRect()
            return {
              bottomAnchored: Math.abs(surface.bottom - innerHeight) <= 2,
              fullWidth: Math.abs(surface.width - innerWidth) <= 2,
              overflow: document.documentElement.scrollWidth > innerWidth,
            }
          })()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return {
              bottomAnchored: decodeBoolean(record["bottomAnchored"]),
              fullWidth: decodeBoolean(record["fullWidth"]),
              overflow: decodeBoolean(record["overflow"]),
            }
          },
        )
        expect(sheet).toEqual({ bottomAnchored: true, fullWidth: true, overflow: false })
        await capture(page, `workspaces-sheet-390-${theme}`)

        await page.pressEscape()
        await until(page, `document.querySelector('.overlay--workspace-details') === null`)
      } finally {
        await page.close()
      }
    }
  }, 30_000)

  test("composer path browser opens in file+folder mode, offers local folder upload, and inserts selected remote file path", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440&theme=dark`)
      await until(page, `!!document.querySelector('button[aria-label="Add to conversation"]')`)
      await page.evaluate(`document.querySelector('button[aria-label="Add to conversation"]').click()`)
      await until(page, `[...document.querySelectorAll('[role="menu"]:popover-open button:not(:disabled)')].some(b => b.textContent.trim() === 'Browse machine files or folders')`)
      await page.evaluate(`[...document.querySelectorAll('[role="menu"]:popover-open button')].find(b => b.textContent.trim() === 'Browse machine files or folders').click()`)
      await until(page, `document.querySelectorAll('.overlay--path-picker .path-picker__row[data-kind="file"]').length > 0`)
      const state = await page.evaluate(
        `(() => ({
          hasLocalUpload: [...document.querySelectorAll('.overlay--path-picker button')].some(b => b.textContent.includes('Upload local folder')),
          fileRows: document.querySelectorAll('.overlay--path-picker .path-picker__row[data-kind="file"]').length,
          dirRows: document.querySelectorAll('.overlay--path-picker .path-picker__row[data-kind="directory"]').length,
        }))()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            hasLocalUpload: decodeBoolean(record["hasLocalUpload"]),
            fileRows: decodeNumber(record["fileRows"]),
            dirRows: decodeNumber(record["dirRows"]),
          }
        },
      )
      expect(state.hasLocalUpload).toBe(true)
      expect(state.fileRows).toBeGreaterThan(0)
      expect(state.dirRows).toBeGreaterThan(0)

      await page.evaluate(`document.querySelector('.overlay--path-picker .path-picker__row[data-kind="file"] .path-picker__item').click()`)
      await page.evaluate(`[...document.querySelectorAll('.overlay--path-picker footer button')].find(b => b.textContent.trim() === 'Insert path').click()`)
      await until(page, `document.querySelector('.overlay--path-picker') === null`)
      const draft = await page.evaluate(`document.querySelector('.composer-resident textarea').value`, decodeString)
      expect(draft).toContain("/Users/me/notes.md")
    } finally {
      await page.close()
    }
  }, 30_000)

  test("projects page renders redesigned master-detail across 1440, 834, and 390 viewports in dark and light themes", async () => {
    for (const [width, height] of [[1440, 900], [834, 1024], [390, 844]] as const) {
      for (const theme of ["dark", "light"] as const) {
        const page = await browser!.openPage()
        try {
          await page.setViewport(width, height)
          if (width < 768) await page.setCoarsePointer(true)
          const scenarioWidth = width < 768 ? 390 : width < 1024 ? 768 : 1440
          await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=coordination-projects-${scenarioWidth}&theme=${theme}`)
          await until(page, `document.querySelectorAll('.project-box').length === 2`)
          await page.evaluate(`document.querySelector('.project-box__link--accent').click()`)
          await until(page, `document.querySelectorAll('.project-card').length === 2 && !!document.querySelector('.projects-detail')`)
          await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}; document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
          expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
          await capture(page, `projects-${width}-${theme}`)
        } finally {
          await page.close()
        }
      }
    }
  }, 45_000)
})
