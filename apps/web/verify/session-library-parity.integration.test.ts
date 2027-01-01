import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeArray, decodeBoolean, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"
import { startRelayDouble } from "../test/relay-double"

const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

const webRoot = import.meta.dir.replace(/\/verify$/, "")
const deviceID = "dev_studio"
const libraryWorkspaceID = "wsp_library"
const libraryProjectID = "prj_library"
const libraryDirectory = "/workspace/library"
const emptyWorkspaceID = "wsp_empty"
const emptyProjectID = "prj_empty"
const emptyDirectory = "/workspace/empty"

type FixtureSession = {
  readonly id: string
  readonly title: string
  readonly projectID: string
  readonly location: { readonly directory: string; readonly workspaceID: string }
  readonly time: { readonly created: number; readonly updated: number; readonly archived?: number; readonly removed?: number }
}

const now = Date.now()
const inventory: readonly FixtureSession[] = [
  {
    id: "ses_waiting_01",
    title: "Waiting root work",
    projectID: libraryProjectID,
    location: { directory: libraryDirectory, workspaceID: libraryWorkspaceID },
    time: { created: now - 5_000, updated: now - 1_000 },
  },
  {
    id: "ses_running_01",
    title: "Running root work",
    projectID: libraryProjectID,
    location: { directory: libraryDirectory, workspaceID: libraryWorkspaceID },
    time: { created: now - 6_000, updated: now - 2_000 },
  },
  {
    id: "ses_idle_01",
    title: "Active idle root work",
    projectID: libraryProjectID,
    location: { directory: libraryDirectory, workspaceID: libraryWorkspaceID },
    time: { created: now - 7_000, updated: now - 3_000 },
  },
  {
    id: "ses_archived_01",
    title: "Archived root work",
    projectID: libraryProjectID,
    location: { directory: libraryDirectory, workspaceID: libraryWorkspaceID },
    time: { created: now - 8_000, updated: now - 4_000, archived: now - 4_000 },
  },
]

const runningIds = new Set(["ses_running_01"])
const waitingIds = new Set(["ses_waiting_01"])

let port = 0
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(
    [`${webRoot}/node_modules/.bin/vite`, "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"],
    {
      cwd: webRoot,
      env: { ...process.env, YCODING_WEB_VERIFY: "1" },
      stdout: "ignore",
      stderr: "ignore",
    },
  )
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const ready = await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then(
      (response) => response.ok,
      () => false,
    )
    if (ready) {
      browser = await launchBrowser(browserPath, 1363, 936)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Session library parity fixture server did not start")
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

async function libraryRelay() {
  return startRelayDouble({
    handler: (request) => {
      if (request.operation === "workspace.list") {
        return {
          ok: true,
          value: {
            data: [
              { id: libraryWorkspaceID, name: "Library", projectID: libraryProjectID, directory: libraryDirectory },
              { id: emptyWorkspaceID, name: "Empty", projectID: emptyProjectID, directory: emptyDirectory },
            ],
          },
        }
      }
      if (request.operation === "session.status") {
        return {
          ok: true,
          value: { running: [...runningIds], attention: [...waitingIds] },
        }
      }
      if (request.operation !== "session.list") return "default"
      const workspace = request.input?.workspace
      const status = request.input?.status
      const search = typeof request.input?.search === "string" ? request.input.search.trim().toLowerCase() : ""
      if (status !== undefined && status !== "waiting" && status !== "running" && status !== "idle") {
        return { ok: false, code: "invalid_message", message: "invalid status" }
      }
      const data = inventory.filter((session) => {
        if (workspace !== undefined && session.location.workspaceID !== workspace) return false
        if (search !== "" && !session.title.toLowerCase().includes(search)) return false
        if (status === undefined) return true
        if (status === "waiting") return waitingIds.has(session.id)
        if (status === "running") return runningIds.has(session.id) && !waitingIds.has(session.id)
        return !runningIds.has(session.id) && !waitingIds.has(session.id) && session.time.archived === undefined
      })
      return {
        ok: true,
        value: {
          data,
          status: {
            running: data.filter((item) => runningIds.has(item.id)).map((item) => item.id),
            attention: data.filter((item) => waitingIds.has(item.id)).map((item) => item.id),
          },
          cursor: {},
        },
      }
    },
  })
}

async function waitForExpression(page: Page, expression: string, description: string) {
  for (let attempt = 0; attempt < 200; attempt += 1) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${description}`)
}

const decodeRowMeta = decodeArray((value: unknown) => {
  const row = decodeRecord(value)
  return {
    sessionID: decodeString(row["sessionID"]),
    deviceID: decodeString(row["deviceID"]),
    workspaceID: decodeString(row["workspaceID"]),
    projectID: decodeString(row["projectID"]),
    openLabel: decodeString(row["openLabel"]),
    openCueVisible: decodeBoolean(row["openCueVisible"]),
    openCueText: decodeString(row["openCueText"]),
    manageVisible: decodeBoolean(row["manageVisible"]),
    manageText: decodeString(row["manageText"]),
    manageClippedX: decodeBoolean(row["manageClippedX"]),
    rowLeft: decodeNumber(row["rowLeft"]),
    rowRight: decodeNumber(row["rowRight"]),
    actions: decodeActionMetrics(row["actions"]),
  }
})

const decodeNumber = (value: unknown): number => {
  if (typeof value !== "number" || !Number.isFinite(value)) throw new Error(`Expected finite number, got ${typeof value}`)
  return value
}

const decodeActionMetrics = (value: unknown) => {
  if (!Array.isArray(value)) throw new Error("Expected action metrics array")
  return value.map((entry) => {
    const item = decodeRecord(entry)
    return {
      left: decodeNumber(item["left"]),
      right: decodeNumber(item["right"]),
      width: decodeNumber(item["width"]),
      height: decodeNumber(item["height"]),
    }
  })
}

const decodeLibrarySnapshot = (value: unknown) => {
  const row = decodeRecord(value)
  return {
    h1: decodeString(row["h1"]),
    checkBar: decodeString(row["checkBar"]),
    carouselCount: decodeString(row["carouselCount"]),
    suiteRailVisible: decodeBoolean(row["suiteRailVisible"]),
    suiteRailWidth: decodeString(row["suiteRailWidth"]),
    suiteCurrent: decodeString(row["suiteCurrent"]),
    duplicateInnerRail: decodeBoolean(row["duplicateInnerRail"]),
    workspaceVisible: decodeBoolean(row["workspaceVisible"]),
    fullSearchVisible: decodeBoolean(row["fullSearchVisible"]),
    hasRemovedRestore: decodeBoolean(row["hasRemovedRestore"]),
    rows: decodeRowMeta(row["rows"]),
    emptyNote: decodeBoolean(row["emptyNote"]),
    errorVisible: decodeBoolean(row["errorVisible"]),
    statusAllPressed: decodeString(row["statusAllPressed"]),
    statusRecentPressed: decodeString(row["statusRecentPressed"]),
    statusArchivedPressed: decodeString(row["statusArchivedPressed"]),
    statusRunningPressed: decodeString(row["statusRunningPressed"]),
    statusWaitingPressed: decodeString(row["statusWaitingPressed"]),
    statusIdlePressed: decodeString(row["statusIdlePressed"]),
    opsNavVisible: decodeBoolean(row["opsNavVisible"]),
    checkBarBorderMatchesDivider: decodeBoolean(row["checkBarBorderMatchesDivider"]),
    checkBarBgMatchesSheet: decodeBoolean(row["checkBarBgMatchesSheet"]),
    headingInViewport: decodeBoolean(row["headingInViewport"]),
    newChatInViewport: decodeBoolean(row["newChatInViewport"]),
    allPagesVisible: decodeBoolean(row["allPagesVisible"]),
    lifecycleSegmented: decodeBoolean(row["lifecycleSegmented"]),
    trackMaxWidth: decodeString(row["trackMaxWidth"]),
    viewportWidth: decodeNumber(row["viewportWidth"]),
    overflowX: decodeBoolean(row["overflowX"]),
  }
}

const snapshotScript = `(() => {
  const visible = (el) => Boolean(el && el.getBoundingClientRect().width > 0 && el.getBoundingClientRect().height > 0 && getComputedStyle(el).display !== 'none' && getComputedStyle(el).visibility !== 'hidden')
  const phoneLayout = Boolean(document.querySelector('.phone'))
  const suiteRail = document.querySelector('.suite-page .preferences__rail')
  const statusButtons = [...document.querySelectorAll('.session-filters[role="group"][aria-label="Session status"] button.session-filters__option')]
  const findPressed = (list, re) => list.find((el) => re.test(el.textContent?.trim() ?? ''))?.getAttribute('aria-pressed') ?? ''
  const rowNodes = phoneLayout
    ? [...document.querySelectorAll('ul[aria-label="Chats"] .phone-chat[data-session-id]')]
    : [...document.querySelectorAll('.sessions-table__row[data-session-id]')]
  const rows = rowNodes.map((el) => {
    const openBtn = phoneLayout ? el.querySelector('button[aria-label^="Open "]') : el.querySelector('button.sessions-table__select')
    const openCue = openBtn
    const manageBtn = phoneLayout ? el.querySelector('button[data-manage]') : el.querySelector('button[data-tooltip="Manage session"]')
    const rowRect = el.getBoundingClientRect()
    const actions = [...(phoneLayout ? el.querySelectorAll('button') : el.querySelectorAll('.sessions-table__actions button'))].map((btn) => {
      const br = btn.getBoundingClientRect()
      return { left: br.left, right: br.right, width: br.width, height: br.height }
    })
    return {
      sessionID: el.getAttribute('data-session-id') ?? '',
      deviceID: el.getAttribute('data-device-id') ?? '',
      workspaceID: el.getAttribute('data-workspace-id') ?? '',
      projectID: el.getAttribute('data-project-id') ?? '',
      openLabel: openBtn?.getAttribute('aria-label') ?? '',
      openCueVisible: visible(openCue),
      openCueText: openCue?.textContent?.trim() ?? '',
      manageVisible: visible(manageBtn),
      manageText: manageBtn?.textContent?.trim() ?? '',
      manageClippedX: Boolean(manageBtn && manageBtn.scrollWidth > manageBtn.clientWidth + 1),
      rowLeft: rowRect.left,
      rowRight: rowRect.right,
      actions,
    }
  })
  document.querySelector('.sessions-page__find > .sessions-page__more:not([open]) > summary')?.click()
  const pageText = document.querySelector('.sessions-page')?.textContent ?? ''
  const phoneScroll = phoneLayout ? document.querySelector('.phone__scroll') : null
  return {
    h1: (phoneLayout ? document.querySelector('.phone__header h1') : document.querySelector('h1.page-head__title'))?.textContent?.trim() ?? '',
    checkBar: document.querySelector('#checkBar')?.textContent?.trim() ?? '',
    carouselCount: String(document.querySelectorAll('.running-sessions').length),
    suiteRailVisible: visible(suiteRail),
    suiteRailWidth: suiteRail ? String(Math.round(suiteRail.getBoundingClientRect().width)) : '0',
    suiteCurrent: suiteRail?.querySelector('button[aria-current="page"]')?.textContent?.trim() ?? '',
    duplicateInnerRail: document.querySelector('.sessions-page__rail') !== null,
    workspaceVisible: visible(phoneLayout ? document.querySelector('.phone-library__workspace button[aria-label="Workspace"]') : document.querySelector('.sessions-page__workspace-select')),
    fullSearchVisible: visible(phoneLayout ? document.querySelector('input[aria-label="Find a session"]') : document.querySelector('.sessions-page__find input[type="search"]')),
    hasRemovedRestore: /Restore removed/i.test(pageText),
    rows,
    emptyNote: /No Sessions yet|Nothing matches that filter\\./i.test(pageText) || document.querySelector('.sessions-page__empty') !== null,
    errorVisible: document.querySelector('[role="alert"]') !== null,
    statusAllPressed: findPressed(statusButtons, /^All\\b/i),
    statusRecentPressed: findPressed(statusButtons, /^Recent\\b/i),
    statusArchivedPressed: findPressed(statusButtons, /^Archived\\b/i),
    statusRunningPressed: findPressed(statusButtons, /^Running\\b/i),
    statusWaitingPressed: findPressed(statusButtons, /^Waiting\\b/i),
    statusIdlePressed: findPressed(statusButtons, /^Idle\\b/i),
    opsNavVisible: visible(document.querySelector('#opsNav')),
    checkBarBorderMatchesDivider: (() => {
      const bar = document.querySelector('#checkBar')
      if (!bar) return false
      const probe = document.createElement('div')
      probe.style.borderTop = '1px solid var(--yc-line-review)'
      document.body.appendChild(probe)
      const expected = getComputedStyle(probe).borderTopColor
      probe.remove()
      return getComputedStyle(bar).borderTopColor === expected
    })(),
    checkBarBgMatchesSheet: (() => {
      const bar = document.querySelector('#checkBar')
      if (!bar) return false
      const probe = document.createElement('div')
      probe.style.backgroundColor = 'var(--yc-plane-review)'
      document.body.appendChild(probe)
      const expected = getComputedStyle(probe).backgroundColor
      probe.remove()
      return getComputedStyle(bar).backgroundColor === expected
    })(),
    headingInViewport: (() => {
      const h1 = phoneLayout ? document.querySelector('.phone__header h1') : document.querySelector('h1.page-head__title')
      if (!h1 || !visible(h1)) return false
      const r = h1.getBoundingClientRect()
      return r.top >= 0 && r.bottom <= window.innerHeight
    })(),
    newChatInViewport: (() => {
      const btn = phoneLayout
        ? document.querySelector('.phone__page button[aria-label^="New chat"]')
        : [...document.querySelectorAll('.sessions-page .page-head button')].find((el) => /New chat/i.test(el.textContent?.trim() ?? ''))
      if (!btn || !visible(btn)) return false
      const r = btn.getBoundingClientRect()
      return r.top >= 0 && r.bottom <= window.innerHeight
    })(),
    allPagesVisible: visible(document.querySelector('.suite-page nav[aria-label="All pages"]')) || visible(document.querySelector('.suite-page button.preferences__back[aria-label="All pages"]')),
    lifecycleSegmented: (() => {
      const group = document.querySelector('.session-filters__lifecycle[role="group"][aria-label="Lifecycle"]')
      if (!group) return false
      const labels = [...group.querySelectorAll('button.session-filters__option')].map((el) => (el.textContent ?? '').trim())
      return labels.some((t) => /^Recent\\b/.test(t)) && labels.some((t) => /^Archived\\b/.test(t)) && labels.some((t) => /^Removed\\b/.test(t))
    })(),
    trackMaxWidth: (() => {
      const inner = document.querySelector('.suite-page--wide > .preferences__body > .preferences__inner')
      return inner ? getComputedStyle(inner).maxWidth : ''
    })(),
    viewportWidth: window.innerWidth,
    overflowX: document.documentElement.scrollWidth > document.documentElement.clientWidth || Boolean(phoneScroll && phoneScroll.scrollWidth > phoneScroll.clientWidth + 1),
  }
})()`

const clickStatusButton = (patternSource: string) =>
  `(() => {
    const pattern = new RegExp(${JSON.stringify(patternSource)}, 'i')
    const button = [...document.querySelectorAll('.session-filters[role="group"][aria-label="Session status"] button.session-filters__option')].find((el) => pattern.test(el.textContent?.trim() ?? ''))
    if (!button) throw new Error('Status button missing: ' + pattern.source)
    button.click()
  })()`

const setSearch = (value: string) =>
  `(() => {
    const input = document.querySelector('.sessions-page__find input[type="search"]')
    if (!input) throw new Error('Search input missing')
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
    setter?.call(input, ${JSON.stringify(value)})
    input.dispatchEvent(new Event('input', { bubbles: true }))
  })()`

const selectWorkspaceOption = (label: string) =>
  `(async () => {
    document.querySelector('.sessions-page__find > .sessions-page__more:not([open]) > summary')?.click()
    const trigger = document.querySelector('.sessions-page__workspace-select button[aria-haspopup]')
    if (!trigger) throw new Error('Workspace selector trigger missing')
    trigger.click()
    for (let i = 0; i < 40; i += 1) {
      const option = [...document.querySelectorAll('[role="option"]')].find((el) => (el.textContent ?? '').trim() === ${JSON.stringify(label)})
      if (option) {
        option.click()
        return true
      }
      await new Promise((resolve) => setTimeout(resolve, 25))
    }
    throw new Error('Workspace option missing: ' + ${JSON.stringify(label)})
  })()`

const decodeDockState = (value: unknown) => {
  const row = decodeRecord(value)
  return {
    checkBar: decodeString(row["checkBar"]),
    dockVisible: decodeBoolean(row["dockVisible"]),
    opsNavVisible: decodeBoolean(row["opsNavVisible"]),
    libraryHeadingVisible: decodeBoolean(row["libraryHeadingVisible"]),
    checkBarBorderMatchesDivider: decodeBoolean(row["checkBarBorderMatchesDivider"]),
    checkBarBgMatchesSheet: decodeBoolean(row["checkBarBgMatchesSheet"]),
  }
}

const dockStateScript = `(() => {
  const visible = (el) => Boolean(el && el.getBoundingClientRect().width > 0 && el.getBoundingClientRect().height > 0 && getComputedStyle(el).display !== 'none' && getComputedStyle(el).visibility !== 'hidden')
  const h1 = document.querySelector('h1.page-head__title')
  const bar = document.querySelector('#checkBar')
  const matchToken = (prop, value) => {
    if (!bar) return false
    const probe = document.createElement('div')
    probe.style.setProperty(prop, value)
    document.body.appendChild(probe)
    const expected = getComputedStyle(probe).getPropertyValue(prop)
    probe.remove()
    return getComputedStyle(bar).getPropertyValue(prop) === expected
  }
  return {
    checkBar: bar?.textContent?.trim() ?? '',
    dockVisible: visible(document.querySelector('#session-companion-panel')),
    opsNavVisible: visible(document.querySelector('#opsNav')),
    libraryHeadingVisible: Boolean(h1 && visible(h1) && h1.textContent?.trim() === 'Session library'),
    checkBarBorderMatchesDivider: matchToken('border-top-color', 'var(--yc-line-review)'),
    checkBarBgMatchesSheet: matchToken('background-color', 'var(--yc-plane-review)'),
  }
})()`

describe("Session library (#71) rendered parity and #04 separation", () => {
  test("keeps #04 dock distinct from #71 library and clears #checkBar when navigating away", async () => {
    const page = await browser!.openPage()
    try {
      await page.navigate(
        `http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded#screen/4`,
      )
      await waitForExpression(
        page,
        `document.querySelector('#session-companion-panel') !== null && /\\b4\\s*\\/\\s*135(?!\\d)/.test(document.querySelector('#checkBar')?.textContent ?? '')`,
        "#04 companion dock and 4 / 135 review bar",
      )
      const dock = await page.evaluate(dockStateScript, decodeDockState)
      expect(dock.dockVisible).toBe(true)
      expect(dock.opsNavVisible).toBe(true)
      expect(dock.checkBar).toContain("4 / 135")
      expect(dock.checkBarBorderMatchesDivider).toBe(true)
      expect(dock.checkBarBgMatchesSheet).toBe(true)
      expect(dock.libraryHeadingVisible).toBe(false)

      await page.navigate(
        `http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1#screen/71`,
      )
      await waitForExpression(
        page,
        `document.querySelector('h1.page-head__title')?.textContent?.trim() === 'Session library' && /\\b71\\s*\\/\\s*135(?!\\d)/.test(document.querySelector('#checkBar')?.textContent ?? '')`,
        "#71 Session library and 71 / 135 review bar",
      )
      const libraryDock = await page.evaluate(dockStateScript, decodeDockState)
      expect(libraryDock.opsNavVisible).toBe(false)
      expect(libraryDock.checkBarBorderMatchesDivider).toBe(true)
      expect(libraryDock.checkBarBgMatchesSheet).toBe(true)

      await page.navigate(
        `http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded`,
      )
      await waitForExpression(
        page,
        `document.querySelector('.conversation-pane') !== null && document.querySelector('#checkBar') === null`,
        "review bar cleared after navigating away",
      )
      const cleared = await page.evaluate(dockStateScript, decodeDockState)
      expect(cleared.checkBar).toBe("")
    } finally {
      await page.close()
    }
  }, 30_000)

  test("#73 opens standalone Manage session for the requested Session and returns to its conversation (W226)", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(1363, 936)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&priorityPins=1&session_id=ses_idle_pinned&device_id=${deviceID}#screen/73`)
      const suite = '.suite-page[aria-label="Session tools"]'
      const target = `${suite} .session-tool-page .session-actions--page[data-session-id="ses_idle_pinned"]`
      const title = `${target} input[aria-label="Session title"]`
      await waitForExpression(page, `location.hash === '#screen/73' && document.querySelector('${title}')?.value === 'Pinned idle' && document.querySelector('#checkBar')?.textContent.includes('73 / 135')`, "requested Session on page 73")
      expect(await page.evaluate(`document.querySelector('${suite} .preferences__heading h1')?.textContent`)).toBe("Manage session")
      expect(await page.evaluate(`document.querySelectorAll('.session-actions--page').length`)).toBe(1)
      expect(await page.evaluate(`document.querySelectorAll('dialog[open], [role="dialog"], .sessions-table, .session-actions__panel').length`)).toBe(0)
      expect(await page.evaluate(`(() => {
        const host = document.querySelector('${target}')
        const title = host.querySelector('input[aria-label="Session title"]')
        const move = host.querySelector('select[aria-label="Target workspace"]')
        return [title.checkVisibility(), title.closest('label').textContent.trim(), move.checkVisibility(), move.closest('label').querySelector('span').textContent.trim()]
      })()`)).toEqual([true, "Title", true, "Move to"])
      const controls = `[...document.querySelectorAll('${target} button')].filter(button => button.checkVisibility()).map(button => button.textContent.trim())`
      expect(await page.evaluate(controls)).toEqual(["Save changes", "Fork", "Archive", "Remove", "Session library", "Restore changes", "Open conversation"])
      const details = `${target} details.session-page__more`
      expect(await page.evaluate(`document.querySelector('${details}').open`)).toBe(false)
      await page.evaluate(`document.querySelector('${details} summary').click()`)
      expect(await page.evaluate(`[...document.querySelectorAll('${details} button')].filter(button => button.checkVisibility()).map(button => button.textContent.trim())`)).toEqual(["Unpin", "Delete permanently"])
      await page.evaluate(`document.querySelector('${details} summary').click(); [...document.querySelectorAll('${target} button')].find(button => button.textContent === 'Open conversation').click()`)
      await waitForExpression(page, `location.hash === '#screen/1' && document.querySelector('.conversation-pane[data-session-view="focus"]')?.checkVisibility() && !document.querySelector('.session-actions--page') && new URLSearchParams(location.search).get('session_id') === 'ses_idle_pinned'`, "same Session conversation")
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 30_000)

  test("#73 Manage targets the matching Session in the filtered library, not a sibling", async () => {
    const relay = await libraryRelay()
    const page = await browser!.openPage()
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&relaySessions=1&relay=${encodeURIComponent(relay.wsURL(deviceID))}#screen/71`)
      const table = '.sessions-page .sessions-table[role="table"][aria-label="Sessions"]'
      const rows = `${table} .sessions-table__row[data-device-id="${deviceID}"][data-workspace-id="${libraryWorkspaceID}"][data-project-id="${libraryProjectID}"]`
      await waitForExpression(page, `document.querySelectorAll('${rows}').length === 4`, "four rows in the expected library")
      await page.evaluate(setSearch("ing root work"))
      await waitForExpression(page, `window.providerAuthState().sessionQuery === 'ing root work' && window.providerAuthState().sessionListStatus === 'ready' && document.querySelectorAll('${rows}').length === 2 && !!document.querySelector('${rows}[data-session-id="ses_waiting_01"]')`, "matching roots only")
      const target = `${rows}[data-session-id="ses_running_01"] .session-actions[data-session-id="ses_running_01"] button[data-tooltip="Manage session"]`
      expect(await page.evaluate(`document.querySelectorAll('${target}').length`)).toBe(1)
      await page.evaluate(`document.querySelector('${target}').focus()`)
      await page.pressKey("Enter", "Enter", 13, "\r")
      await waitForExpression(page, `!!document.querySelector('dialog[open] .session-actions__panel')`, "Manage dialog")
      expect(await page.evaluate(`document.querySelector('dialog[open] input[aria-label="Session title"]').value`)).toBe("Running root work")
      await page.pressEscape()
      await waitForExpression(page, `!document.querySelector('dialog[open]') && document.activeElement === document.querySelector('${target}')`, "focus on the same Session")
    } finally {
      await page.close()
      await relay.stop()
    }
  }, 30_000)

  test("renders v3 rail, scoped identities, real lifecycle/status rows, search, empty workspace, and mobile actions without carousel", async () => {
    const relay = await libraryRelay()
    const page = await browser!.openPage()
    try {
      await page.setViewport(1363, 936)
      await page.navigate(
        `http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&relaySessions=1&relay=${encodeURIComponent(relay.wsURL(deviceID))}#screen/71`,
      )
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessions.length === 4 && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 4 && /\\b71\\s*\\/\\s*135(?!\\d)/.test(document.querySelector('#checkBar')?.textContent ?? '')`,
        "initial 4 scoped rows and 71 / 135 review bar",
      )

      const initial = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(initial.h1).toBe("Session library")
      expect(initial.checkBar).toContain("71 / 135")
      expect(initial.opsNavVisible).toBe(false)
      expect(initial.checkBarBorderMatchesDivider).toBe(true)
      expect(initial.checkBarBgMatchesSheet).toBe(true)
      expect(initial.headingInViewport).toBe(true)
      expect(initial.newChatInViewport).toBe(true)
      expect(initial.allPagesVisible).toBe(true)
      expect(initial.lifecycleSegmented).toBe(true)
      expect(initial.trackMaxWidth).toBe("945px")
      expect(initial.overflowX).toBe(false)
      expect(initial.carouselCount).toBe("0")
      expect(initial.suiteRailVisible).toBe(true)
      expect(initial.suiteCurrent).toBe("Session library")
      expect(initial.duplicateInnerRail).toBe(false)
      expect(initial.workspaceVisible).toBe(true)
      expect(initial.fullSearchVisible).toBe(true)
      expect(initial.hasRemovedRestore).toBe(false)
      expect(initial.rows.map((row) => row.sessionID).sort()).toEqual([
        "ses_archived_01",
        "ses_idle_01",
        "ses_running_01",
        "ses_waiting_01",
      ])
      for (const row of initial.rows) {
        expect(row.deviceID).toBe(deviceID)
        expect(row.workspaceID).toBe(libraryWorkspaceID)
        expect(row.projectID).toBe(libraryProjectID)
        expect(row.openLabel).toMatch(/^Open\s+.+/)
        expect(row.openCueVisible).toBe(true)
        expect(row.openCueText).toBe("Open")
        expect(row.manageVisible).toBe(true)
        expect(row.manageText).toBe("Manage")
      }

      await page.setViewport(950, 800)
      await waitForExpression(
        page,
        `Math.round(document.querySelector('.suite-page .preferences__rail')?.getBoundingClientRect().width ?? 0) === 240`,
        "240px suite rail at 950px",
      )
      const tablet = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(tablet.opsNavVisible).toBe(false)
      expect(tablet.headingInViewport).toBe(true)
      expect(tablet.newChatInViewport).toBe(true)
      expect(tablet.allPagesVisible).toBe(true)
      expect(tablet.overflowX).toBe(false)
      await page.setViewport(950, 816)
      await waitForExpression(
        page,
        `Math.round(document.querySelector('.suite-page .preferences__rail')?.getBoundingClientRect().width ?? 0) === 240`,
        "240px suite rail at 950x816",
      )
      const tabletTall = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(tabletTall.opsNavVisible).toBe(false)
      expect(tabletTall.headingInViewport).toBe(true)
      expect(tabletTall.newChatInViewport).toBe(true)
      expect(tabletTall.allPagesVisible).toBe(true)
      expect(tabletTall.overflowX).toBe(false)
      await page.setViewport(375, 812)
      await waitForExpression(
        page,
        `document.querySelector('.suite-page button.preferences__back[aria-label="All pages"]') !== null`,
        "All pages toggle at 375px",
      )
      const phone = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(phone.opsNavVisible).toBe(false)
      expect(phone.headingInViewport).toBe(true)
      expect(phone.newChatInViewport).toBe(true)
      expect(phone.allPagesVisible).toBe(true)
      expect(phone.overflowX).toBe(false)
      await page.setViewport(1363, 936)
      await waitForExpression(
        page,
        `document.querySelector('.session-filters[role="group"][aria-label="Session status"] button.session-filters__option') !== null`,
        "wide session filters restored at 1363px",
      )

      await page.evaluate(clickStatusButton("^Recent\\b"))
      await waitForExpression(
        page,
        `document.querySelectorAll('.sessions-table__row[data-session-id]').length === 3`,
        "recent rows",
      )
      const recent = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(recent.statusRecentPressed).toBe("true")
      expect(recent.rows.map((row) => row.sessionID).sort()).toEqual([
        "ses_idle_01",
        "ses_running_01",
        "ses_waiting_01",
      ])

      await page.evaluate(clickStatusButton("^Archived\\b"))
      await waitForExpression(
        page,
        `document.querySelectorAll('.sessions-table__row[data-session-id]').length === 1 && document.querySelector('.sessions-table__row[data-session-id="ses_archived_01"]') !== null`,
        "archived row",
      )
      const archived = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(archived.statusArchivedPressed).toBe("true")
      expect(archived.rows.map((row) => row.sessionID)).toEqual(["ses_archived_01"])

      await page.evaluate(clickStatusButton("^All\\b"))
      await waitForExpression(
        page,
        `document.querySelectorAll('.sessions-table__row[data-session-id]').length === 4`,
        "all rows restored",
      )
      const railAll = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(railAll.statusAllPressed).toBe("true")

      await page.evaluate(clickStatusButton("^Running\\b"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionFilter === 'running' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 1`,
        "running row",
      )
      const running = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(running.statusRunningPressed).toBe("true")
      expect(running.rows.map((row) => row.sessionID)).toEqual(["ses_running_01"])

      await page.evaluate(clickStatusButton("^Waiting\\b"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionFilter === 'waiting' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 1`,
        "waiting row",
      )
      const waiting = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(waiting.statusWaitingPressed).toBe("true")
      expect(waiting.rows.map((row) => row.sessionID)).toEqual(["ses_waiting_01"])

      await page.evaluate(clickStatusButton("^Idle\\b"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionFilter === 'idle' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 1`,
        "idle row",
      )
      const idle = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(idle.statusIdlePressed).toBe("true")
      expect(idle.rows.map((row) => row.sessionID)).toEqual(["ses_idle_01"])

      await page.evaluate(clickStatusButton("^All\\b"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionFilter === 'all' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 4`,
        "all rows restored from status filter",
      )

      await page.evaluate(setSearch("Running root work"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionQuery === 'Running root work' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 1`,
        "search matching running row",
      )
      const matched = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(matched.rows.map((row) => row.sessionID)).toEqual(["ses_running_01"])

      await page.evaluate(setSearch("no-matching-session-query"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionQuery === 'no-matching-session-query' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 0`,
        "unmatched search empty state",
      )
      const unmatched = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(unmatched.rows).toEqual([])
      expect(unmatched.emptyNote).toBe(true)
      expect(unmatched.errorVisible).toBe(false)

      await page.evaluate(setSearch(""))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionQuery === '' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 4`,
        "search cleared restores 4 rows",
      )

      await page.evaluate(selectWorkspaceOption("Empty"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().selectedWorkspaceID === 'wsp_empty' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 0`,
        "empty workspace legitimate empty state",
      )
      const emptyWorkspace = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(emptyWorkspace.rows).toEqual([])
      expect(emptyWorkspace.emptyNote).toBe(true)
      expect(emptyWorkspace.errorVisible).toBe(false)

      await page.evaluate(selectWorkspaceOption("Library"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().selectedWorkspaceID === 'wsp_library' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row[data-session-id]').length === 4`,
        "library workspace restored",
      )

      await page.setViewport(375, 812)
      await waitForExpression(
        page,
        `document.querySelectorAll('ul[aria-label="Chats"] .phone-chat[data-session-id]').length === 4`,
        "mobile viewport rows settled",
      )
      const mobile = await page.evaluate(snapshotScript, decodeLibrarySnapshot)
      expect(mobile.carouselCount).toBe("0")
      expect(mobile.suiteRailVisible).toBe(false)
      expect(mobile.duplicateInnerRail).toBe(false)
      expect(mobile.workspaceVisible).toBe(true)
      expect(mobile.fullSearchVisible).toBe(true)
      expect(await page.evaluate(`document.querySelector('.suite-page .preferences__back')?.textContent?.trim() ?? ''`, decodeString)).toBe("All pages")
      for (const row of mobile.rows) {
        expect(row.deviceID).toBe(deviceID)
        expect(row.workspaceID).toBe(libraryWorkspaceID)
        expect(row.projectID).toBe(libraryProjectID)
        expect(row.openLabel).toMatch(/^Open\s+.+/)
        expect(row.openCueVisible).toBe(true)
        expect(row.manageVisible).toBe(true)
      }
      expect(mobile.overflowX).toBe(false)
      expect(mobile.rows.length).toBe(4)
      expect(new Set(mobile.rows.map((row) => row.sessionID).filter(Boolean)).size).toBe(4)
      for (const row of mobile.rows) {
        expect(row.manageText).toBe("Manage")
        expect(row.manageClippedX).toBe(false)
        expect(row.actions.length).toBe(2)
        for (const [index, btn] of row.actions.entries()) {
          expect(btn.width).toBeGreaterThanOrEqual(44)
          expect(btn.height).toBeGreaterThanOrEqual(44)
          expect(btn.left).toBeGreaterThanOrEqual(row.rowLeft - 1)
          expect(btn.right).toBeLessThanOrEqual(row.rowRight + 1)
          expect(btn.left).toBeGreaterThanOrEqual(-1)
          expect(btn.right).toBeLessThanOrEqual(mobile.viewportWidth + 1)
          const next = row.actions[index + 1]
          if (next) expect(btn.right).toBeLessThanOrEqual(next.left + 1)
        }
      }
      await page.evaluate(`document.querySelector('.suite-page button.preferences__back[aria-label="All pages"]')?.click()`)
      await waitForExpression(
        page,
        `Boolean(document.querySelector('.suite-page.preferences--list .preferences__rail button[aria-current="page"]'))`,
        "All pages rail opens on 375px Session library",
      )
      expect(await page.evaluate(`document.querySelector('.suite-page .preferences__rail button[aria-current="page"]')?.textContent?.trim() ?? ''`, decodeString)).toBe("Session library")
    } finally {
      await page.close()
      await relay.stop()
    }
  }, 45_000)

  test("cross-workspace roots, reversible actions and a separately confirmed permanent deletion", async () => {
    const otherWorkspaceID = "wsp_other"
    const otherProjectID = "prj_other"
    const otherDirectory = "/workspace/other"
    const crossRoot: FixtureSession = {
      id: "ses_other_running",
      title: "Other workspace active root",
      projectID: otherProjectID,
      location: { directory: otherDirectory, workspaceID: otherWorkspaceID },
      time: { created: now - 4_000, updated: now - 500 },
    }
    const rowsByID = new Map<string, FixtureSession>([...inventory, crossRoot].map((item) => [item.id, item]))
    const activeRunning = new Set([...runningIds, crossRoot.id])
    const ops: { readonly operation: string; readonly removed?: boolean }[] = []
    const relay = await startRelayDouble({
      handler: (request) => {
        if (request.operation === "workspace.list") {
          return {
            ok: true,
            value: {
              data: [
                { id: libraryWorkspaceID, name: "Library", projectID: libraryProjectID, directory: libraryDirectory },
                { id: otherWorkspaceID, name: "Other", projectID: otherProjectID, directory: otherDirectory },
              ],
            },
          }
        }
        if (request.operation === "session.status") {
          return { ok: true, value: { running: [...activeRunning], attention: [...waitingIds] } }
        }
        if (request.operation === "session.archive") {
          const removed = request.input?.removed === true
          ops.push({ operation: "session.archive", ...(removed ? { removed: true } : {}) })
          const target = request.sessionID === undefined ? undefined : rowsByID.get(request.sessionID)
          if (target) {
            const stamped = Date.now()
            rowsByID.set(target.id, {
              ...target,
              time: {
                ...target.time,
                archived: target.time.archived ?? stamped,
                ...(removed ? { removed: target.time.removed ?? stamped } : {}),
              },
            })
          }
          return { ok: true, value: { data: {} } }
        }
        if (request.operation === "session.unarchive") {
          ops.push({ operation: "session.unarchive" })
          const target = request.sessionID === undefined ? undefined : rowsByID.get(request.sessionID)
          if (target) {
            rowsByID.set(target.id, {
              ...target,
              time: { created: target.time.created, updated: Date.now() },
            })
          }
          return { ok: true, value: { data: {} } }
        }
        if (request.operation === "session.remove") {
          expect(request.sessionID).toBe("ses_idle_01")
          expect(request.input).toEqual({ commandID: expect.stringMatching(/^.{1,128}$/) })
          rowsByID.delete("ses_idle_01")
          ops.push({ operation: "session.remove" })
          return { ok: true, value: { data: {} } }
        }
        if (request.operation !== "session.list") return "default"
        const workspace = request.input?.workspace
        const status = request.input?.status
        const data = [...rowsByID.values()].filter((session) => {
          if (workspace !== undefined && session.location.workspaceID !== workspace) return false
          if (status === undefined) return true
          if (status === "waiting") return waitingIds.has(session.id)
          if (status === "running") return activeRunning.has(session.id) && !waitingIds.has(session.id)
          return !activeRunning.has(session.id) && !waitingIds.has(session.id) && session.time.archived === undefined && session.time.removed === undefined
        })
        return {
          ok: true,
          value: {
            data,
            status: {
              running: data.filter((item) => activeRunning.has(item.id)).map((item) => item.id),
              attention: data.filter((item) => waitingIds.has(item.id)).map((item) => item.id),
            },
            cursor: {},
          },
        }
      },
    })
    const page = await browser!.openPage()
    try {
      await page.setViewport(1363, 936)
      await page.navigate(
        `http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&relaySessions=1&relay=${encodeURIComponent(relay.wsURL(deviceID))}#screen/71`,
      )
      await waitForExpression(
        page,
        `document.querySelectorAll('.sessions-table__row[data-session-id]').length === 4 && document.querySelector('.sessions-page__cross-workspace [data-session-id="ses_other_running"]') !== null`,
        "library rows and cross-workspace active root",
      )
      expect(await page.evaluate(`document.querySelector('.sessions-page__cross-workspace')?.textContent ?? ''`, decodeString)).toContain("Other workspace active root")
      expect(await page.evaluate(`document.querySelector('.sessions-page__cross-workspace')?.textContent ?? ''`, decodeString)).toContain("Other")

      await page.evaluate(`document.querySelector('.sessions-table__row[data-session-id="ses_idle_01"] button[data-tooltip="Manage session"]').click()`)
      await waitForExpression(page, `document.querySelector('dialog[open] .session-actions__panel') !== null`, "manage dialog open for archive")
      await page.evaluate(`[...document.querySelectorAll('dialog[open] button')].find((el) => el.textContent?.trim() === 'Archive').click()`)
      await waitForExpression(page, `document.querySelector('.sessions-page__undo button') !== null`, "Restore button visible after archive")
      expect(ops).toContainEqual({ operation: "session.archive" })
      expect(await page.evaluate(`document.querySelector('.sessions-page__undo')?.textContent ?? ''`, decodeString)).toContain("Archived Active idle root work.")
      expect(await page.evaluate(`document.querySelector('.sessions-page__undo button')?.textContent?.trim() ?? ''`, decodeString)).toBe("Restore")
      await page.evaluate(`document.querySelector('dialog[open]')?.querySelector('button[aria-label="Close"]')?.click()`)
      await page.evaluate(`document.querySelector('.sessions-page__undo button').click()`)
      await waitForExpression(page, `document.querySelector('.sessions-page__undo') === null`, "Archive restore clears after session.unarchive")

      await page.evaluate(`document.querySelector('.sessions-table__row[data-session-id="ses_idle_01"] button[data-tooltip="Manage session"]').click()`)
      await waitForExpression(page, `document.querySelector('dialog[open] .session-actions__panel') !== null`, "manage dialog open for removal")
      await page.evaluate(`[...document.querySelectorAll('dialog[open] button')].find((el) => el.textContent?.trim() === 'Remove from workspace').click()`)
      await waitForExpression(page, `document.querySelector('.sessions-page__undo button') !== null`, "Undo removal button visible after workspace removal")
      expect(ops).toContainEqual({ operation: "session.archive", removed: true })
      expect(await page.evaluate(`document.querySelector('.sessions-page__undo')?.textContent ?? ''`, decodeString)).toContain("Removed Active idle root work from workspace.")
      expect(await page.evaluate(`document.querySelector('.sessions-page__undo button')?.textContent?.trim() ?? ''`, decodeString)).toBe("Undo removal")
      await page.evaluate(`document.querySelector('dialog[open]')?.querySelector('button[aria-label="Close"]')?.click()`)
      await page.evaluate(`document.querySelector('.sessions-page__undo button').click()`)
      await waitForExpression(page, `document.querySelector('.sessions-page__undo') === null`, "Undo removal clears after session.unarchive")
      expect(ops.filter((entry) => entry.operation === "session.unarchive")).toHaveLength(2)
      expect(ops.some((entry) => entry.operation === "session.remove")).toBe(false)
      const row = `.sessions-table__row[data-session-id="ses_idle_01"]`
      await waitForExpression(page, `document.querySelector('${row}') !== null`, "restored target is available")
      await page.evaluate(`document.querySelector('${row} button[data-tooltip="Manage session"]').click()`)
      await waitForExpression(page, `document.querySelector('dialog[open] .session-actions__panel') !== null`, "manage before permanent deletion")
      await page.evaluate(`[...document.querySelectorAll('dialog[open] button')].find(button => button.textContent.trim() === 'Delete permanently').click()`)
      await waitForExpression(page, `document.querySelector('dialog[open] .device-cleanup-actions') !== null`, "named confirmation")
      expect(ops.filter(item => item.operation === "session.remove")).toHaveLength(0)
      await page.evaluate(`(() => { const button=document.querySelector('dialog[open] .device-cleanup-actions .button--danger'); button.click(); button.click() })()`)
      await waitForExpression(page, `document.querySelector('${row}') === null && !document.querySelector('dialog[open]')`, "deleted target stays absent")
      expect(ops.filter(item => item.operation === "session.remove")).toHaveLength(1)
      expect(await page.evaluate(`!!document.querySelector('.sessions-table__row[data-session-id="ses_running_01"]') && !document.querySelector('.sessions-page__undo')`)).toBe(true)
    } finally {
      await page.close()
      await relay.stop()
    }
  }, 45_000)
})
