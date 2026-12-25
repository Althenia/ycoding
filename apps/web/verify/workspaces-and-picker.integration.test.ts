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
}, 30_000)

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
    expect(await page.evaluate(`document.querySelector('.workspace-nav__inspect[aria-current="true"]') === null`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`!document.querySelector('.workspaces-detail')`, decodeBoolean)).toBe(true)
    await page.evaluate(`(() => {
      const button = document.querySelector('.workspace-nav__inspect')
      button.focus()
      button.dispatchEvent(new KeyboardEvent('keydown', {key: 'End', bubbles: true, cancelable: true}))
    })()`)
    expect(await page.evaluate(`document.activeElement === [...document.querySelectorAll('.workspace-nav__inspect')].at(-1)`, decodeBoolean)).toBe(true)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-current')`, decodeString)).toBe("true")
    await page.evaluate(`document.querySelector('.workspaces-disclosure__summary').click()`)
    await until(page, `!!document.querySelector('.workspaces-detail')`)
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
  test("desktop (1440x900) renders single-column register with inline explorer inside disclosure, never opens a bottom sheet, and centers the path picker modal", async () => {
    for (const theme of ["dark", "light"] as const) {
      const page = await openWorkspaces(1440, 900, theme)
      try {
        expect(await page.evaluate(`document.querySelector('.workspace-nav__inspect[aria-current="true"]') === null`, decodeBoolean)).toBe(true)
        expect(await page.evaluate(`!document.querySelector('.workspaces-disclosure')`, decodeBoolean)).toBe(true)

        await page.evaluate(`document.querySelector('.workspaces-page .workspace-nav__inspect').click()`)
        await until(page, `!!document.querySelector('.workspaces-disclosure')`)
        const collapsed = await page.evaluate(
          `(() => {
            const hero = document.querySelector('.workspaces-band--landscape').getBoundingClientRect()
            const rail = document.querySelector('.workspaces-rail').getBoundingClientRect()
            const actions = document.querySelector('.workspaces-actions').getBoundingClientRect()
            const disclosure = document.querySelector('.workspaces-disclosure')
            return {
              heroHeight154: Math.abs(hero.height - 154) <= 2,
              fullWidth: rail.width >= 600,
              actionsBelow: actions.top >= rail.bottom - 1,
              disclosureClosed: !disclosure.hasAttribute('open'),
              hasBottomSheet: document.querySelector('.overlay--workspace-details') !== null,
              overflow: document.documentElement.scrollWidth > innerWidth,
            }
          })()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return {
              heroHeight154: decodeBoolean(record["heroHeight154"]),
              fullWidth: decodeBoolean(record["fullWidth"]),
              actionsBelow: decodeBoolean(record["actionsBelow"]),
              disclosureClosed: decodeBoolean(record["disclosureClosed"]),
              hasBottomSheet: decodeBoolean(record["hasBottomSheet"]),
              overflow: decodeBoolean(record["overflow"]),
            }
          },
        )
        expect(collapsed).toEqual({
          heroHeight154: true,
          fullWidth: true,
          actionsBelow: true,
          disclosureClosed: true,
          hasBottomSheet: false,
          overflow: false,
        })

        await page.evaluate(`document.querySelector('.workspaces-disclosure__summary').click()`)
        await until(page, `document.querySelectorAll('.workspaces-detail .path-picker__row').length > 0`)
        await capture(page, `workspaces-1440-${theme}`)

        await page.evaluate(`document.querySelectorAll('.workspaces-page .workspace-nav__inspect')[1]?.click()`)
        expect(await page.evaluate(`document.querySelector('.overlay--workspace-details') === null`)).toBe(true)

        await page.evaluate(`[...document.querySelectorAll('button')].find(b => b.textContent.trim() === 'Add folder').click()`)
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
          await page.evaluate(`(() => { const d = document.querySelector('.workspaces-disclosure'); if (d && !d.hasAttribute('open')) d.querySelector('.workspaces-disclosure__summary')?.click() })()`)
          await until(page, `(document.querySelector('.workspaces-detail__path')?.textContent ?? '').includes('scratch-pad')`)
          expect(await page.evaluate(`document.querySelector('.workspaces-detail__path')?.textContent ?? ''`, decodeString)).toContain("scratch-pad")
        }
      } finally {
        await page.close()
      }
    }
  }, 45_000)

  test("tablet (834x1024) renders single-column register with disclosure and zero overflow", async () => {
    for (const theme of ["dark", "light"] as const) {
      const page = await openWorkspaces(834, 1024, theme)
      try {
        await page.evaluate(`document.querySelector('.workspaces-page .workspace-nav__inspect').click()`)
        await until(page, `!!document.querySelector('.workspaces-disclosure')`)
        await page.evaluate(`document.querySelector('.workspaces-disclosure__summary').click()`)
        await until(page, `document.querySelectorAll('.workspaces-detail .path-picker__row').length > 0`)
        const layout = await page.evaluate(
          `(() => {
            const rail = document.querySelector('.workspaces-rail').getBoundingClientRect()
            const detail = document.querySelector('.workspaces-detail').getBoundingClientRect()
            return {
              stacked: rail.bottom <= detail.top + 1 && rail.width >= 400 && detail.width >= 400,
              overflow: document.documentElement.scrollWidth > innerWidth,
            }
          })()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return { stacked: decodeBoolean(record["stacked"]), overflow: decodeBoolean(record["overflow"]) }
          },
        )
        expect(layout).toEqual({ stacked: true, overflow: false })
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
            noInitialSelection: document.querySelector('.workspace-nav__inspect[aria-current="true"]') === null,
            noDetailBeforeSelect: document.querySelector('.workspaces-detail') === null,
            overflow: document.documentElement.scrollWidth > innerWidth,
          }))()`,
          (value: unknown) => {
            const record = decodeRecord(value)
            return {
              noInitialSelection: decodeBoolean(record["noInitialSelection"]),
              noDetailBeforeSelect: decodeBoolean(record["noDetailBeforeSelect"]),
              overflow: decodeBoolean(record["overflow"]),
            }
          },
        )
        expect(before).toEqual({ noInitialSelection: true, noDetailBeforeSelect: true, overflow: false })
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
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&noSelection=1&theme=dark`)
      await until(page, `!!document.querySelector('button[aria-label="Browse machine files or folders"]:not(:disabled)')`)
      await page.evaluate(`document.querySelector('button[aria-label="Browse machine files or folders"]').click()`)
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
      const draft = await page.evaluate(`document.querySelector('.new-session-composer textarea').value`, decodeString)
      expect(draft).toContain("/Users/me/notes.md")
    } finally {
      await page.close()
    }
  }, 30_000)

  test("a folder path typed before the first listing arrives is not replaced and Go opens it", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&noSelection=1&theme=dark&latency=700`)
      await until(page, `!!document.querySelector('button[aria-label="Browse machine files or folders"]:not(:disabled)')`, 20_000)
      const address = `document.querySelector('.overlay--path-picker input[aria-label="Folder path on connected machine"]')`
      await page.evaluate(`document.querySelector('button[aria-label="Browse machine files or folders"]').click()`)
      await until(page, `!!${address}`)
      await page.evaluate(`(() => { const input = ${address}; input.value = '/Users/me/Archive'; input.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
      await until(page, `document.querySelectorAll('.overlay--path-picker .path-picker__row').length > 0`)
      expect(await page.evaluate(`${address}.value`, decodeString)).toBe("/Users/me/Archive")
      await page.evaluate(`document.querySelector('.overlay--path-picker .path-picker__address button[type="submit"]').click()`)
      await until(page, `document.querySelector('.overlay--path-picker .path-picker__crumbs [aria-current="location"]')?.textContent.includes('Archive')`)
    } finally {
      await page.close()
    }
  }, 45_000)

  test.each([[1440, 900], [375, 812]])("an open Session reaches the machine file browser and inserts the selected path at %ix%i", async (width, height) => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=conversation-workspace-1440&theme=dark`)
      const more = `[...document.querySelectorAll('button[aria-label="More workspace tools"]:not(:disabled)')].find((item) => item.getClientRects().length > 0)`
      await until(page, `!!${more}`, 20_000)
      await page.evaluate(`${more}.click()`)
      const browse = `[...document.querySelectorAll('[role="menu"][aria-label="More workspace tools"] button[role="menuitem"]')].find((item) => item.textContent.trim().startsWith('Browse') && item.getClientRects().length > 0)`
      await until(page, `!!${browse}`)
      await page.evaluate(`${browse}.click()`)
      await until(page, `document.querySelectorAll('.overlay--path-picker .path-picker__row[data-kind="file"]').length > 0`)
      expect(await page.evaluate(`[...document.querySelectorAll('.overlay--path-picker button')].some(b => b.textContent.includes('Upload local folder'))`)).toBe(true)
      expect(await page.evaluate(`document.querySelectorAll('.overlay--path-picker .path-picker__row[data-kind="directory"]').length > 0`)).toBe(true)
      await page.evaluate(`document.querySelector('.overlay--path-picker .path-picker__row[data-kind="file"] .path-picker__item').click()`)
      await page.evaluate(`[...document.querySelectorAll('.overlay--path-picker footer button')].find(b => b.textContent.trim() === 'Insert path').click()`)
      await until(page, `document.querySelector('.overlay--path-picker') === null`)
      expect(await page.evaluate(`document.querySelector('.composer-resident textarea').value`, decodeString)).toContain("/Users/me/notes.md")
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
          await until(page, `!!document.querySelector('.project-home')`)
          await page.evaluate(`[...document.querySelectorAll('.projects button')].find(button => button.textContent.trim() === 'Execution').click()`)
          await until(page, `!!document.querySelector('.projects-detail .project-execution__more') && !document.querySelector('.projects-rail')`)
          await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}; document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
          expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
          await capture(page, `projects-${width}-${theme}`)
        } finally {
          await page.close()
        }
      }
    }
  }, 45_000)

  test("renders hero order, path truncation, collapsed disclosure, and real Open Sessions route link", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=workspaces&workspaces=many&sessionGroups=empty`)
      await until(page, `document.querySelectorAll('.workspaces-page .workspace-nav__item').length === 5`)
      const unselected = await page.evaluate(
        `(() => {
          const newProject = [...document.querySelectorAll('.workspaces-actions button')].find(b => b.textContent.trim() === 'New project')
          const newChat = [...document.querySelectorAll('.workspaces-actions button')].find(b => b.textContent.trim() === 'New chat')
          return {
            pathText: document.querySelector('.workspaces-band__path')?.textContent?.trim() ?? '',
            hasCurrent: document.querySelector('.workspace-nav__inspect[aria-current="true"]') !== null,
            hasCheck: document.querySelector('.workspace-nav__check') !== null,
            hasDisclosure: document.querySelector('.workspaces-disclosure') !== null,
            hasDetail: document.querySelector('.workspaces-detail') !== null,
            newProjectDisabled: newProject ? newProject.hasAttribute('disabled') : false,
            newChatDisabled: newChat ? newChat.hasAttribute('disabled') : false,
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            pathText: decodeString(record["pathText"]),
            hasCurrent: decodeBoolean(record["hasCurrent"]),
            hasCheck: decodeBoolean(record["hasCheck"]),
            hasDisclosure: decodeBoolean(record["hasDisclosure"]),
            hasDetail: decodeBoolean(record["hasDetail"]),
            newProjectDisabled: decodeBoolean(record["newProjectDisabled"]),
            newChatDisabled: decodeBoolean(record["newChatDisabled"]),
          }
        },
      )
      expect(unselected).toEqual({
        pathText: "No workspace selected",
        hasCurrent: false,
        hasCheck: false,
        hasDisclosure: false,
        hasDetail: false,
        newProjectDisabled: true,
        newChatDisabled: true,
      })

      await page.evaluate(`document.querySelectorAll('.workspaces-page .workspace-nav__inspect')[0].click()`)
      await until(page, `!!document.querySelector('.workspaces-disclosure')`)
      const shortPath = await page.evaluate(
        `(() => {
          const p = document.querySelector('.workspaces-band__path')
          return {
            text: p?.textContent?.trim() ?? '',
            hasVisual: p?.querySelector('.workspaces-band__path-visual') !== null,
            hasSr: p?.querySelector('.workspaces-band__path-sr') !== null,
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            text: decodeString(record["text"]),
            hasVisual: decodeBoolean(record["hasVisual"]),
            hasSr: decodeBoolean(record["hasSr"]),
          }
        },
      )
      expect(shortPath).toEqual({ text: "/workspace/ycoding", hasVisual: false, hasSr: false })

      await page.evaluate(`document.querySelectorAll('.workspaces-page .workspace-nav__inspect')[2].click()`)
      await until(page, `document.querySelector('.workspaces-band__path')?.getAttribute('title') === '/Users/me/.local/share/ycoding/worktrees/repo_abc/office'`)
      const interior = await page.evaluate(
        `(() => {
          const page = document.querySelector('.workspaces-page')
          const nodes = [
            page.querySelector('.workspaces-head__eyebrow'),
            page.querySelector('h1'),
            page.querySelector('.workspaces-band--landscape'),
            page.querySelector('.workspaces-band__landscape'),
            page.querySelector('.workspaces-band__scrim'),
            page.querySelector('.workspaces-band__kicker'),
            page.querySelector('.workspaces-band__path'),
            page.querySelector('.workspaces-rail'),
            page.querySelector('.workspaces-actions'),
            page.querySelector('.workspaces-disclosure'),
          ]
          const inOrder = nodes.every((node, i) => node !== null && (i === 0 || (nodes[i - 1].compareDocumentPosition(node) & (Node.DOCUMENT_POSITION_FOLLOWING | Node.DOCUMENT_POSITION_CONTAINED_BY)) !== 0))
          const band = page.querySelector('.workspaces-band')
          const path = page.querySelector('.workspaces-band__path')
          const visual = path?.querySelector('.workspaces-band__path-visual')?.textContent ?? ''
          const sr = path?.querySelector('.workspaces-band__path-sr')?.textContent ?? ''
          const actions = page.querySelector('.workspaces-actions')
          const disclosure = page.querySelector('.workspaces-disclosure')
          const sessionsLink = disclosure?.querySelector('a[aria-label="Open workspace Sessions"]')
          const selectedRow = page.querySelector('.workspace-nav__item[data-selected="true"]')
          const rowPath = selectedRow?.querySelector('.workspace-nav__path')
          const rowMeta = selectedRow?.querySelector('.project-meta')
          return {
            inOrder,
            bandInteractive: band?.querySelector('button, a') !== null,
            title: path?.getAttribute('title') ?? '',
            visual,
            sr,
            hasAddFolder: actions?.textContent?.includes('Add folder') ?? false,
            hasNewChat: actions?.textContent?.includes('New chat') ?? false,
            hasPrimaryButton: actions?.querySelector('.button.button--primary') !== null,
            hasNewProject: actions?.textContent?.includes('New project') ?? false,
            hasFilter: page.querySelector('input[aria-label="Filter workspaces"]') !== null,
            hasCheck: selectedRow?.querySelector('.workspace-nav__check') !== null,
            hasChevron: page.querySelector('.workspace-nav__chevron') !== null,
            rowOrderOk: rowPath !== null && rowMeta !== null && (rowPath.compareDocumentPosition(rowMeta) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0,
            disclosureOpen: disclosure?.hasAttribute('open') ?? true,
            hasSummary: disclosure?.querySelector('.workspaces-disclosure__summary') !== null,
            collapsedExplorerRows: disclosure?.querySelectorAll('.path-picker__row').length ?? -1,
            hasRegistered: disclosure?.textContent?.includes('Registered') ?? false,
            hasTrackedCopies: disclosure?.textContent?.includes('Tracked working copies') ?? false,
            hasFolderExplorer: disclosure?.textContent?.includes('Folder explorer') ?? false,
            sessionsHref: sessionsLink?.getAttribute('href') ?? '',
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            inOrder: decodeBoolean(record["inOrder"]),
            bandInteractive: decodeBoolean(record["bandInteractive"]),
            title: decodeString(record["title"]),
            visual: decodeString(record["visual"]),
            sr: decodeString(record["sr"]),
            hasAddFolder: decodeBoolean(record["hasAddFolder"]),
            hasNewChat: decodeBoolean(record["hasNewChat"]),
            hasPrimaryButton: decodeBoolean(record["hasPrimaryButton"]),
            hasNewProject: decodeBoolean(record["hasNewProject"]),
            hasFilter: decodeBoolean(record["hasFilter"]),
            hasCheck: decodeBoolean(record["hasCheck"]),
            hasChevron: decodeBoolean(record["hasChevron"]),
            rowOrderOk: decodeBoolean(record["rowOrderOk"]),
            disclosureOpen: decodeBoolean(record["disclosureOpen"]),
            hasSummary: decodeBoolean(record["hasSummary"]),
            collapsedExplorerRows: decodeNumber(record["collapsedExplorerRows"]),
            hasRegistered: decodeBoolean(record["hasRegistered"]),
            hasTrackedCopies: decodeBoolean(record["hasTrackedCopies"]),
            hasFolderExplorer: decodeBoolean(record["hasFolderExplorer"]),
            sessionsHref: decodeString(record["sessionsHref"]),
          }
        },
      )
      expect(interior.inOrder).toBe(true)
      expect(interior.bandInteractive).toBe(false)
      expect(interior.title).toBe("/Users/me/.local/share/ycoding/worktrees/repo_abc/office")
      expect(interior.visual.length).toBeLessThanOrEqual(46)
      expect(interior.visual).toContain("/Users")
      expect(interior.visual).toContain("…")
      expect(interior.visual).toContain("office")
      expect(interior.sr).toBe("/Users/me/.local/share/ycoding/worktrees/repo_abc/office")
      expect(interior.hasAddFolder).toBe(true)
      expect(interior.hasNewChat).toBe(true)
      expect(interior.hasPrimaryButton).toBe(true)
      expect(interior.hasNewProject).toBe(true)
      expect(interior.hasFilter).toBe(true)
      expect(interior.hasCheck).toBe(true)
      expect(interior.hasChevron).toBe(true)
      expect(interior.rowOrderOk).toBe(true)
      expect(interior.disclosureOpen).toBe(false)
      expect(interior.hasSummary).toBe(true)
      expect(interior.collapsedExplorerRows).toBe(0)
      expect(interior.hasRegistered).toBe(true)
      expect(interior.hasTrackedCopies).toBe(true)
      expect(interior.hasFolderExplorer).toBe(true)
      expect(interior.sessionsHref).toBe("/remote/sessions")

      await page.evaluate(`(() => {
        const input = document.querySelector('input[aria-label="Filter workspaces"]')
        input.value = 'llama-cpp-proxy'
        input.dispatchEvent(new Event('input', { bubbles: true }))
      })()`)
      await until(page, `document.querySelectorAll('.workspaces-page .workspace-nav__item').length === 1`)
      const filteredHidden = await page.evaluate(
        `(() => {
          const newProject = [...document.querySelectorAll('.workspaces-actions button')].find(b => b.textContent.trim() === 'New project')
          const newChat = [...document.querySelectorAll('.workspaces-actions button')].find(b => b.textContent.trim() === 'New chat')
          return {
            hasCurrent: document.querySelector('.workspace-nav__inspect[aria-current="true"]') !== null,
            hasCheck: document.querySelector('.workspace-nav__check') !== null,
            hasDisclosure: document.querySelector('.workspaces-disclosure') !== null,
            hasDetail: document.querySelector('.workspaces-detail') !== null,
            newProjectDisabled: newProject ? newProject.hasAttribute('disabled') : false,
            newChatDisabled: newChat ? newChat.hasAttribute('disabled') : false,
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            hasCurrent: decodeBoolean(record["hasCurrent"]),
            hasCheck: decodeBoolean(record["hasCheck"]),
            hasDisclosure: decodeBoolean(record["hasDisclosure"]),
            hasDetail: decodeBoolean(record["hasDetail"]),
            newProjectDisabled: decodeBoolean(record["newProjectDisabled"]),
            newChatDisabled: decodeBoolean(record["newChatDisabled"]),
          }
        },
      )
      expect(filteredHidden).toEqual({
        hasCurrent: false,
        hasCheck: false,
        hasDisclosure: false,
        hasDetail: false,
        newProjectDisabled: true,
        newChatDisabled: true,
      })

      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=workspaces&workspaces=many`)
      await until(page, `document.querySelectorAll('.workspaces-page .workspace-nav__item').length === 5 && !!document.querySelector('.workspaces-disclosure')`)
      const committed = await page.evaluate(
        `(() => {
          const newProject = [...document.querySelectorAll('.workspaces-actions button')].find(b => b.textContent.trim() === 'New project')
          const newChat = [...document.querySelectorAll('.workspaces-actions button')].find(b => b.textContent.trim() === 'New chat')
          return {
            pathText: document.querySelector('.workspaces-band__path')?.textContent?.trim() ?? '',
            hasCurrent: document.querySelector('.workspace-nav__inspect[aria-current="true"]') !== null,
            hasCheck: document.querySelector('.workspace-nav__check') !== null,
            hasDisclosure: document.querySelector('.workspaces-disclosure') !== null,
            newProjectDisabled: newProject ? newProject.hasAttribute('disabled') : true,
            newChatDisabled: newChat ? newChat.hasAttribute('disabled') : true,
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            pathText: decodeString(record["pathText"]),
            hasCurrent: decodeBoolean(record["hasCurrent"]),
            hasCheck: decodeBoolean(record["hasCheck"]),
            hasDisclosure: decodeBoolean(record["hasDisclosure"]),
            newProjectDisabled: decodeBoolean(record["newProjectDisabled"]),
            newChatDisabled: decodeBoolean(record["newChatDisabled"]),
          }
        },
      )
      expect(committed).toEqual({
        pathText: "/workspace/ycoding",
        hasCurrent: true,
        hasCheck: true,
        hasDisclosure: true,
        newProjectDisabled: false,
        newChatDisabled: false,
      })
    } finally {
      await page.close()
    }
  }, 30_000)

  test("renders exact reported workspace branch without leaking onto sibling rows or from team tasks", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=workspaces&workspaces=branch`)
      await until(page, `document.querySelectorAll('.workspaces-page .workspace-nav__item').length === 2`)
      const state = await page.evaluate(
        `(() => {
          const rows = [...document.querySelectorAll('.workspaces-page .workspace-nav__item')]
          return {
            firstBranch: rows[0]?.querySelector('.workspace-nav__branch')?.textContent?.trim() ?? '',
            secondHasBranch: rows[1]?.querySelector('.workspace-nav__branch') !== null,
            firstMeta: rows[0]?.querySelector('.project-meta')?.textContent ?? '',
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            firstBranch: decodeString(record["firstBranch"]),
            secondHasBranch: decodeBoolean(record["secondHasBranch"]),
            firstMeta: decodeString(record["firstMeta"]),
          }
        },
      )
      expect(state.firstBranch).toBe("feat/exact-branch")
      expect(state.secondHasBranch).toBe(false)
      expect(state.firstMeta).toContain("ycoding")
    } finally {
      await page.close()
    }
  }, 30_000)

  test("keeps heading, landscape band, and Add folder action in empty state", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1440, 900)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=workspaces&workspaces=empty`)
      await until(page, `!!document.querySelector('.workspaces-empty')`)
      const text = await page.evaluate(`document.querySelector('.workspaces-page')?.textContent ?? ''`, decodeString)
      const hasBand = await page.evaluate(`document.querySelector('.workspaces-band--landscape') !== null`, decodeBoolean)
      expect(text).toContain("PROJECT COORDINATION")
      expect(hasBand).toBe(true)
      expect(text).toContain("No previously opened workspaces")
      expect(text).toContain("Add folder")
    } finally {
      await page.close()
    }
  }, 30_000)
})
