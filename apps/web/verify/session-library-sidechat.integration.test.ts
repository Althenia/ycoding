import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { decodeArray, decodeBoolean, decodeRecord, decodeString, launchBrowser } from "./cdp"
import { freePort } from "./free-port"
import { startRelayDouble } from "../test/relay-double"

const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

const webRoot = import.meta.dir.replace(/\/verify$/, "")
const directory = "/workspace/library"
const workspaceID = "wsp_library"
const projectID = "prj_library"
const deviceID = "dev_studio"

type FixtureSession = {
  readonly id: string
  readonly title: string
  readonly projectID: string
  readonly location: { readonly directory: string; readonly workspaceID: string }
  readonly time: { readonly created: number; readonly updated: number; readonly archived?: number }
  readonly parentID?: string
  readonly agent?: string
}

const now = Date.now()
const inventory: readonly FixtureSession[] = [
  {
    id: "ses_waiting_01",
    title: "Waiting root work",
    projectID,
    location: { directory, workspaceID },
    time: { created: now - 5_000, updated: now - 1_000 },
  },
  {
    id: "ses_running_01",
    title: "Running root work",
    projectID,
    location: { directory, workspaceID },
    time: { created: now - 6_000, updated: now - 2_000 },
  },
  {
    id: "ses_idle_01",
    title: "Active idle root work",
    projectID,
    location: { directory, workspaceID },
    time: { created: now - 7_000, updated: now - 3_000 },
  },
  {
    id: "ses_archived_01",
    title: "Archived root work",
    projectID,
    location: { directory, workspaceID },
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
      browser = await launchBrowser(browserPath, 1440, 900)
      return
    }
    await Bun.sleep(100)
  }
  throw new Error("Session library and side-chat fixture server did not start")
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
        return { ok: true, value: { data: [{ id: workspaceID, name: "Library", projectID, directory }] } }
      }
      if (request.operation === "session.status") {
        return {
          ok: true,
          value: { running: [...runningIds], attention: [...waitingIds] },
        }
      }
      if (request.operation !== "session.list") return "default"
      const status = request.input?.status
      if (status !== undefined && status !== "waiting" && status !== "running" && status !== "idle") {
        return { ok: false, code: "invalid_message", message: "invalid status" }
      }
      const data = inventory.filter((session) => {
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

async function waitForSelector(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>, selector: string) {
  for (let attempt = 0; attempt < 160; attempt += 1) {
    if (await page.evaluate(`document.querySelector(${JSON.stringify(selector)}) !== null`)) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for selector: ${selector}`)
}

async function waitForExpression(
  page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>,
  expression: string,
  description: string,
) {
  for (let attempt = 0; attempt < 160; attempt += 1) {
    if (await page.evaluate(expression)) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${description}`)
}

const decodeLibrarySnapshot = (value: unknown) => {
  const record = decodeRecord(value)
  return {
    domIds: decodeArray(decodeString)(record["domIds"]),
    archivedPressed: decodeString(record["archivedPressed"]),
    archivedLabel: decodeString(record["archivedLabel"]),
    idleLabel: decodeString(record["idleLabel"]),
    summary: decodeString(record["summary"]),
    archivedAttrs: decodeRecord(record["archivedAttrs"]),
  }
}

const librarySnapshotScript = `(() => {
  const rows = [...document.querySelectorAll('.sessions-table__row')]
  const buttons = [...document.querySelectorAll('.session-filters button.session-filters__option')]
  const archivedBtn = buttons.find((button) => /^Archived\\b/.test(button.textContent?.trim() ?? ''))
  const idleBtn = buttons.find((button) => /^Idle\\b/.test(button.textContent?.trim() ?? ''))
  const archivedRow = document.querySelector('.sessions-table__row[data-session-id="ses_archived_01"]')
  const note = [...document.querySelectorAll('.sessions-page__content .panel__note')].find((el) => (el.textContent ?? '').includes('Showing '))
  return {
    domIds: rows.map((row) => row.dataset.sessionId ?? ''),
    archivedPressed: archivedBtn?.getAttribute('aria-pressed') ?? '',
    archivedLabel: archivedBtn?.textContent?.trim() ?? '',
    idleLabel: idleBtn?.textContent?.trim() ?? '',
    summary: note?.textContent?.trim() ?? '',
    archivedAttrs: archivedRow ? {
      sessionID: archivedRow.getAttribute('data-session-id') ?? '',
      deviceID: archivedRow.getAttribute('data-device-id') ?? '',
      workspaceID: archivedRow.getAttribute('data-workspace-id') ?? '',
      projectID: archivedRow.getAttribute('data-project-id') ?? '',
    } : {},
  }
})()`

const clickFilter = (patternSource: string) =>
  `(() => {
    const pattern = new RegExp(${JSON.stringify(patternSource)})
    const button = [...document.querySelectorAll('.session-filters button.session-filters__option')].find((el) => pattern.test(el.textContent?.trim() ?? ''))
    if (!button) throw new Error('Filter button missing: ' + pattern.source)
    button.click()
  })()`

describe("session library archive filter and side-chat return", () => {
  test("Archived filter shows only archived rows, Idle excludes them, and no invalid status is sent", async () => {
    const relay = await libraryRelay()
    const page = await browser!.openPage()
    try {
      await page.navigate(
        `http://127.0.0.1:${port}/verify/remote.html?view=sessions&noSelection=1&relaySessions=1&relay=${encodeURIComponent(relay.wsURL(deviceID))}`,
      )
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessions.length === 4 && document.querySelectorAll('.sessions-table__row').length === 4`,
        "initial 4 session rows",
      )

      const initial = await page.evaluate(librarySnapshotScript, decodeLibrarySnapshot)
      expect(initial.idleLabel).toBe("Idle (1)")
      expect(initial.archivedLabel).toBe("Archived (1)")
      expect(initial.archivedPressed).toBe("false")
      expect(initial.archivedAttrs).toEqual({
        sessionID: "ses_archived_01",
        deviceID,
        workspaceID,
        projectID,
      })

      await page.evaluate(clickFilter("^Idle\\b"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionFilter === 'idle' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row').length === 1`,
        "idle-filtered row",
      )
      const idleView = await page.evaluate(librarySnapshotScript, decodeLibrarySnapshot)
      expect(idleView.domIds).toEqual(["ses_idle_01"])
      expect(idleView.summary).toContain("Showing 1 loaded")

      const afterIdleRequests = relay.requests.filter((request) => request.operation === "session.list")
      expect(afterIdleRequests.some((request) => request.input?.status === "idle")).toBe(true)

      const requestCountBeforeArchived = afterIdleRequests.length
      await page.evaluate(clickFilter("^Archived\\b"))
      await waitForExpression(
        page,
        `window.providerAuthState?.().sessionFilter === 'all' && window.providerAuthState?.().sessionListStatus === 'ready' && document.querySelectorAll('.sessions-table__row').length === 1 && document.querySelector('.sessions-table__row[data-session-id="ses_archived_01"]') !== null`,
        "archived-filtered row",
      )
      const archivedView = await page.evaluate(librarySnapshotScript, decodeLibrarySnapshot)
      expect(archivedView.archivedPressed).toBe("true")
      expect(archivedView.domIds).toEqual(["ses_archived_01"])
      expect(archivedView.summary).toContain("Showing 1 loaded")

      const allListRequests = relay.requests.filter((request) => request.operation === "session.list")
      expect(allListRequests.length).toBeGreaterThan(requestCountBeforeArchived)
      expect(allListRequests.every((request) => request.input?.status !== "archived")).toBe(true)
      expect(allListRequests.at(-1)?.input?.status).toBeUndefined()

      await page.evaluate(clickFilter("^All\\b"))
      await waitForExpression(
        page,
        `document.querySelectorAll('.sessions-table__row').length === 4`,
        "all 4 rows restored",
      )
      const restored = await page.evaluate(librarySnapshotScript, decodeLibrarySnapshot)
      expect(restored.archivedPressed).toBe("false")
      expect(restored.domIds).toContain("ses_archived_01")
      expect(restored.domIds).toContain("ses_idle_01")
    } finally {
      await page.close()
      await relay.stop()
    }
  }, 30_000)

  test("the Side chats page lists the Session's side chats on a phone, where the Session panel stays closed", async () => {
    const page = await browser!.openPage()
    try {
      await page.setViewport(375, 812)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
      await waitForSelector(page, ".composer__input:not([disabled])")
      await page.evaluate(`location.hash = '#screen/74'`)
      await waitForSelector(page, ".session-tool-page")
      await waitForExpression(
        page,
        `document.querySelector('.session-tool-page [aria-label="Side question"]') !== null`,
        "the side chat on its page",
      )
    } finally {
      await page.close()
    }
  }, 30_000)

  test("side-chat return restores the parent draft in memory and excludes ordinary and sibling sessions", async () => {
    const page = await browser!.openPage()
    const parentDraft = "Keep parent draft across side chat"
    try {
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&presentation=conversation&team=two`)
      await waitForSelector(page, ".composer__input:not([disabled])")
      await waitForSelector(page, '[aria-label="Open Team"]')

      expect(
        await page.evaluate(`document.querySelector('[data-action="return-to-source-session"]') === null`),
        "ordinary root session excludes return control",
      ).toBe(true)

      await page.evaluate(
        `(() => {
          const input = document.querySelector('.composer__input')
          input.value = ${JSON.stringify(parentDraft)}
          input.dispatchEvent(new Event('input', { bubbles: true }))
        })()`,
      )

      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      await waitForSelector(page, '.team-view [data-tab="side-chats"]')
      await page.evaluate(`document.querySelector('.team-view [data-tab="side-chats"]').click()`)
      await waitForSelector(page, '#team-panel-side-chats [data-session-id="ses_btw"] button[data-action="open"]')
      await page.evaluate(
        `document.querySelector('#team-panel-side-chats [data-session-id="ses_btw"] button[data-action="open"]').click()`,
      )

      await waitForExpression(
        page,
        `new URLSearchParams(location.search).get('session_id') === 'ses_btw' && document.querySelector('[data-action="return-to-source-session"]') !== null`,
        "side-chat route and return button",
      )

      const returnMeta = await page.evaluate(
        `(() => {
          const button = document.querySelector('[data-action="return-to-source-session"]')
          return {
            label: button?.getAttribute('aria-label') ?? '',
            visible: Boolean(button && button.getClientRects().length > 0),
          }
        })()`,
        (value: unknown) => {
          const record = decodeRecord(value)
          return {
            label: decodeString(record["label"]),
            visible: decodeBoolean(record["visible"]),
          }
        },
      )
      expect(returnMeta.visible).toBe(true)
      expect(returnMeta.label).toContain("Stream remote output safely")

      await page.evaluate(`document.querySelector('[data-action="return-to-source-session"]').click()`)
      await waitForExpression(
        page,
        `new URLSearchParams(location.search).get('session_id') === 'ses_fixture' && document.querySelector('.composer__input') !== null`,
        "return to parent session",
      )
      expect(await page.evaluate(`document.querySelector('.composer__input')?.value ?? ''`)).toBe(parentDraft)
      expect(await page.evaluate(`document.querySelector('[data-action="return-to-source-session"]') === null`)).toBe(
        true,
      )

      await page.evaluate(`document.querySelector('[aria-label="Open Team"]').click()`)
      await waitForSelector(page, '.team-view [data-tab="subagents"]')
      await page.evaluate(`document.querySelector('.team-view [data-tab="subagents"]').click()`)
      await waitForSelector(page, '#team-panel-subagents [data-session-id="ses_child"] button[data-action="open"]')
      await page.evaluate(
        `document.querySelector('#team-panel-subagents [data-session-id="ses_child"] button[data-action="open"]').click()`,
      )
      await waitForExpression(
        page,
        `new URLSearchParams(location.search).get('session_id') === 'ses_child'`,
        "sibling subagent route",
      )
      await page.evaluate(`new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))`)
      expect(
        await page.evaluate(`document.querySelector('[data-action="return-to-source-session"]') === null`),
        "sibling subagent excludes side-chat return control",
      ).toBe(true)
    } finally {
      await page.close()
    }
  }, 30_000)
})
