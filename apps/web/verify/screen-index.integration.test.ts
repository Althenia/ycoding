import { afterAll, beforeAll, expect, test } from "bun:test"
import { decodeArray, decodeBoolean, decodeNullable, decodeNumber, decodeRecord, decodeString, launchBrowser, type Page } from "./cdp"
import { freePort } from "./free-port"

const chrome = process.env.YCODING_WEB_CHROME
if (!chrome) throw new Error("Set YCODING_WEB_CHROME to Chrome or Chromium 152 or newer.")

let port = 0
let server: ReturnType<typeof Bun.spawn>
let browser: Awaited<ReturnType<typeof launchBrowser>>

const decodeScreenSummary = (value: unknown) => {
  const row = decodeRecord(value)
  return {
    groups: decodeNumber(row.groups),
    rows: decodeNumber(row.rows),
    uniqueIds: decodeNumber(row.uniqueIds),
    first: decodeString(row.first),
    last: decodeString(row.last),
    checkedTotal: decodeString(row.checkedTotal),
    foot: decodeString(row.foot),
    hasSearch: decodeBoolean(row.hasSearch),
    width: decodeNumber(row.width),
    height: decodeNumber(row.height),
    overflowX: decodeBoolean(row.overflowX),
  }
}

const decodeEventList = decodeArray((value: unknown) => {
  const row = decodeRecord(value)
  return {
    detail: decodeNumber(row.detail),
    path: decodeString(row.path),
    dialogOpen: decodeBoolean(row.dialogOpen),
    sessionView: decodeNullable(decodeString)(row.sessionView),
    companionOpen: decodeBoolean(row.companionOpen),
    teamWorkspace: decodeBoolean(row.teamWorkspace),
    usageDock: decodeBoolean(row.usageDock),
    composerReady: decodeBoolean(row.composerReady),
  }
})

const decodeSimpleEventList = decodeArray((value: unknown) => {
  const row = decodeRecord(value)
  return {
    detail: decodeNumber(row.detail),
    path: decodeString(row.path),
  }
})

beforeAll(async () => {
  port = await freePort()
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let i = 0; i < 120; i++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((response) => response.ok).catch(() => false)) break
    await Bun.sleep(100)
  }
  browser = await launchBrowser(chrome, 1440, 900)
}, 30_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
})

const until = async (page: Page, expression: string, label: string, attempts = 320) => {
  for (let attempt = 0; attempt < attempts; attempt++) {
    if (await page.evaluate(expression) === true) return
    await Bun.sleep(25)
  }
  throw new Error(`Timed out waiting for ${label}`)
}

const open = async (width = 1440, height = 900, hash = "") => {
  const page = await browser.openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&acceptedPreview=1&sessionView=focus&details=folded${hash}`)
  const ready = hash
    ? `document.querySelector('#opsNav .index-launch, #checkBar [data-action="screens"]') !== null`
    : `document.querySelector('#opsNav .index-launch') !== null && document.querySelector('.conversation-pane') !== null`
  await until(page, ready, "workspace and Screens button")
  return page
}

test("ScreenIndexDialog opens modally with 19 groups, 135 unique screens, search, Tab wrap, v3 persistence and #screen/N", async () => {
  const page = await open()
  try {
    expect(await page.evaluate(`document.querySelector('#directory') === null`)).toBe(true)

    await page.evaluate(`document.querySelector('#opsNav .index-launch').focus()`)
    await page.evaluate(`document.querySelector('#opsNav .index-launch').click()`)
    await until(
      page,
      `(() => { const d = document.querySelector('#directory'); return Boolean(d && d.open && d.matches(':modal')) })()`,
      "ScreenIndexDialog to open as a modal",
      80,
    )

    const summary = await page.evaluate(`(() => {
      const d = document.querySelector('#directory')
      const rect = d.getBoundingClientRect()
      const groups = d.querySelectorAll('.screen-grid > section').length
      const rows = d.querySelectorAll('.screen-link').length
      const uniqueIds = new Set([...d.querySelectorAll('.jump-to[data-screen]')].map((el) => el.dataset.screen)).size
      const first = d.querySelector('.jump-to[data-screen="1"]')?.innerText?.replace(/\\s+/g, ' ').trim() ?? ''
      const last = d.querySelector('.jump-to[data-screen="135"]')?.innerText?.replace(/\\s+/g, ' ').trim() ?? ''
      const foot = d.querySelector('.review-foot')?.textContent?.replace(/\\s+/g, ' ').trim() ?? ''
      const checkedTotal = d.querySelector('#checkedTotal')?.textContent?.trim() ?? ''
      const hasSearch = d.querySelector('#idxQ') !== null
      return { groups, rows, uniqueIds, first, last, foot, checkedTotal, hasSearch, width: rect.width, height: rect.height, overflowX: d.scrollWidth > d.clientWidth + 1 }
    })()`, decodeScreenSummary)

    expect(summary.groups).toBe(19)
    expect(summary.rows).toBe(135)
    expect(summary.uniqueIds).toBe(135)
    expect(summary.hasSearch).toBe(true)
    expect(summary.first).toBe("01 Focus & composer")
    expect(summary.last).toBe("135 Motion & typography")
    expect(summary.checkedTotal).toBe("0 of 135 checked")
    expect(summary.foot).toContain("Checks stay in this browser")
    expect(summary.foot).toContain("Start review")
    expect(summary.width).toBeGreaterThan(200)
    expect(summary.height).toBeGreaterThan(200)
    expect(summary.overflowX).toBe(false)

    await page.evaluate(`(() => {
      const input = document.querySelector('#idxQ')
      input.value = 'usage reports'
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })()`)
    await until(page, `document.querySelector('#checkedTotal')?.textContent?.trim() === '13 matches'`, "search filter to show 13 matches")
    expect(await page.evaluate(`document.querySelectorAll('#directory .screen-link:not([hidden])').length`)).toBe(13)
    expect(await page.evaluate(`document.querySelectorAll('#directory .screen-grid > section:not([hidden])').length`)).toBe(1)

    await page.evaluate(`(() => {
      const input = document.querySelector('#idxQ')
      input.value = ''
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })()`)
    await until(page, `document.querySelector('#checkedTotal')?.textContent?.trim() === '0 of 135 checked'`, "clearing search filter")

    await page.evaluate(`document.querySelector('#directory .review-foot .btn.primary').focus()`)
    await page.pressKey("Tab", "Tab", 9)
    expect(await page.evaluate(`document.activeElement?.id === 'idxQ'`)).toBe(true)

    await page.pressKey("Tab", "Tab", 9, undefined, 8)
    expect(await page.evaluate(`document.activeElement?.classList.contains('primary') === true && document.activeElement?.closest('#directory') !== null`)).toBe(true)

    await page.pressEscape()
    await until(page, `document.querySelector('#directory') === null`, "ScreenIndexDialog to close on Escape")
    expect(await page.evaluate(`document.activeElement === document.querySelector('#opsNav .index-launch')`)).toBe(true)

    await page.evaluate(`document.querySelector('#opsNav .index-launch').click()`)
    await until(
      page,
      `(() => { const d = document.querySelector('#directory'); return Boolean(d && d.open && d.matches(':modal')) })()`,
      "ScreenIndexDialog to reopen as a modal",
      80,
    )
    await page.evaluate(`document.querySelector('#directory .index-close').click()`)
    await until(page, `document.querySelector('#directory') === null`, "ScreenIndexDialog to close on close button")
    expect(await page.evaluate(`document.activeElement === document.querySelector('#opsNav .index-launch')`)).toBe(true)

    await page.evaluate(`document.querySelector('#opsNav .index-launch').click()`)
    await until(
      page,
      `(() => { const d = document.querySelector('#directory'); return Boolean(d && d.open && d.matches(':modal')) })()`,
      "ScreenIndexDialog to reopen for backdrop click",
      80,
    )
    await page.evaluate(`(() => {
      const d = document.querySelector('#directory')
      d.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 2, clientY: 2 }))
    })()`)
    await until(page, `document.querySelector('#directory') === null`, "ScreenIndexDialog to close on backdrop click")
    expect(await page.evaluate(`document.activeElement === document.querySelector('#opsNav .index-launch')`)).toBe(true)

    await page.setViewport(390, 844)
    await page.evaluate(`document.querySelector('#opsNav .index-launch').click()`)
    await until(
      page,
      `(() => { const d = document.querySelector('#directory'); return Boolean(d && d.open && d.matches(':modal')) })()`,
      "ScreenIndexDialog to open modally at 390px",
      80,
    )
    expect(await page.evaluate(`(() => { const d = document.querySelector('#directory'); return d.scrollWidth <= d.clientWidth + 1 })()`)).toBe(true)
    await page.evaluate(`document.querySelector('#directory .screen-check[data-screen="1"]').click()`)
    await until(page, `document.querySelector('#checkedTotal')?.textContent?.trim() === '1 of 135 checked'`, "check counter update")
    expect(await page.evaluate(`document.querySelector('#directory .review-foot .btn.primary')?.textContent?.trim()`)).toBe("Continue")
    expect(await page.evaluate(`Object.keys(localStorage).some((k) => k.startsWith('ycoding.screen-review:v3:'))`)).toBe(true)

    await page.evaluate(`document.querySelector('#directory .jump-to[data-screen="1"]').click()`)
    await until(page, `document.querySelector('#directory') === null && document.querySelector('#checkBar')?.textContent?.includes('1 / 135')`, "review bar after jumping to screen 1")
    expect(await page.evaluate(`location.hash`)).toBe("#screen/1")

    await page.evaluate(`document.querySelector('#checkBar [data-action="prev"]').click()`)
    await until(page, `document.querySelector('#checkBar')?.textContent?.includes('135 / 135')`, "review bar wrap from 1 to 135")
    expect(await page.evaluate(`document.querySelector('#checkBar strong')?.textContent?.trim()`)).toBe("Motion & typography")
    expect(await page.evaluate(`location.hash`)).toBe("#screen/135")

    await page.evaluate(`document.querySelector('#checkBar [data-action="next"]').click()`)
    await until(page, `document.querySelector('#checkBar')?.textContent?.includes('1 / 135')`, "review bar wrap from 135 to 1")

    await page.evaluate(`document.querySelector('#checkBar [data-action="screens"]').focus()`)
    await page.evaluate(`document.querySelector('#checkBar [data-action="screens"]').click()`)
    await until(
      page,
      `(() => { const d = document.querySelector('#directory'); return Boolean(d && d.open && d.matches(':modal') && d.querySelector('.screen-link.here .jump-to[data-screen="1"]')) })()`,
      "ScreenIndexDialog reopen from review bar",
      80,
    )
    await page.evaluate(`(() => {
      const input = document.querySelector('#idxQ')
      input.value = 'provider limits'
      input.dispatchEvent(new Event('input', { bubbles: true }))
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    })()`)
    await until(page, `document.querySelector('#directory') === null && document.querySelector('#checkBar')?.textContent?.includes('129 / 135') && location.pathname === '/remote/usage'`, "Enter jump to 129 Provider limits")
    expect(await page.evaluate(`location.hash`)).toBe("#screen/129")

    await page.evaluate(`document.querySelector('#checkBar [data-action="exit"]').click()`)
    await until(page, `document.querySelector('#checkBar') === null`, "review bar exit")
    expect(await page.evaluate(`location.hash`)).toBe("")
  } finally {
    await page.close()
  }
}, 45_000)

test("a direct Session link restores its dock instead of replacing the conversation with a management page", async () => {
  for (const screen of [4, 6, 16, 17]) {
    const page = await browser.openPage()
    try {
      await page.setViewport(1363, 936)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&machines=distinct&session_id=ses_fixture&device_id=dev_studio#screen/${screen}`)
      await until(page, `!!document.querySelector('#checkBar strong')`, `review position ${screen}`)
      expect(await page.evaluate(`location.pathname`)).toBe("/remote/session")
      await until(page, `!!document.querySelector('#session-companion-panel .quick-dock[data-screen="${screen}"]')`, `Session dock ${screen}`)
      expect(await page.evaluate(`new URLSearchParams(location.search).get('session_id')`)).toBe("ses_fixture")
      expect(await page.evaluate(`window.remoteOperationReport().transports`)).toBe(1)
      if (screen === 4) {
        await until(page, `!!document.querySelector('.quick-dock__session button')`, "Session rows")
        expect(await page.evaluate(`(() => {
          const library = document.querySelector('.quick-dock__body > .quick-dock__row')
          const first = document.querySelector('.quick-dock__session button')
          const heading = document.querySelector('.quick-dock h3')
          const last = document.querySelectorAll('.quick-dock__session').item(document.querySelectorAll('.quick-dock__session').length - 1)
          return [library.querySelectorAll('svg:first-child path').length, first.querySelector('svg').getBoundingClientRect().width,
            getComputedStyle(first.querySelector('svg')).strokeWidth, Math.round(heading.getBoundingClientRect().top - last.getBoundingClientRect().bottom)]
        })()`)).toEqual([2, 17, "1.85px", 23])
      }
    } finally { await page.close() }
  }
}, 60_000)

test("Sessions overlays the workspace between navigation and review without compressing the phone header", async () => {
  const page = await browser.openPage()
  try {
    for (const [width, height] of [[375, 812], [779, 816]] as const) {
      await page.setViewport(width, height)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&session_id=ses_fixture&device_id=dev_studio#screen/4`)
      await until(page, `!!document.querySelector('.quick-dock__session button')`, "Session rows")
      await until(page, `document.querySelector('#session-companion-panel')?.getAnimations().length === 0`, "settled Sessions panel")
      expect(await page.evaluate(`(() => {
        const rect = selector => document.querySelector(selector).getBoundingClientRect()
        const panel = rect('#session-companion-panel')
        const nav = rect('#opsNav')
        const review = rect('#checkBar')
        return [nav.width, review.width, panel.width, panel.right, panel.top - nav.bottom, panel.bottom - review.top, rect('.workspace').width]
      })()`)).toEqual([width, width, Math.min(394, width), width, 0, 0, width])
    }
  } finally { await page.close() }
}, 30_000)

test("direct #screen/N hash opens target route and review bar", async () => {
  const page = await open(1440, 900, "#screen/118")
  try {
    await until(page, `location.pathname === '/remote/usage' && document.querySelector('#checkBar')?.textContent?.includes('118 / 135') && document.querySelector('#opsNav') === null`, "hash #screen/118 route")
    expect(await page.evaluate(`document.querySelector('#checkBar strong')?.textContent?.trim()`)).toBe("Models")

    await page.evaluate(`location.hash = '#screen/99'`)
    await until(page, `location.pathname === '/remote/session' && document.querySelector('.conversation-pane')?.dataset.sessionView === 'board' && document.querySelector('#checkBar')?.textContent?.includes('99 / 135') && document.querySelector('#opsNav') === null`, "hashchange #screen/99 route")
  } finally {
    await page.close()
  }
}, 45_000)

test("file review opens in Changes while Team review remains separate", async () => {
  const page = await open()
  try {
    for (const screen of [22, 88]) {
      await page.evaluate(`document.querySelector('#opsNav .index-launch').click()`)
      await until(page, `!!document.querySelector('.jump-to[data-screen="${screen}"]')`, "review destination")
      await page.evaluate(`document.querySelector('.jump-to[data-screen="${screen}"]').click()`)
      await until(page, `document.querySelector('#checkBar')?.textContent.includes('${screen} / 135') && !!document.querySelector('#session-companion-panel:not([inert])')`, "review dock")
      expect(await page.evaluate(`!!document.querySelector('#companion-changes:not([hidden]) .focus-changes')?.getClientRects().length`)).toBe(screen === 22)
    }
  } finally { await page.close() }
}, 30_000)

test("all 135 ycoding-screen events dispatch uniquely after target routes and panels mount", async () => {
  const page = await open()
  try {
    await page.evaluate(`(() => {
      window.__screenEvents = []
      window.addEventListener('ycoding-screen', (event) => {
        if (!(event instanceof CustomEvent)) return
        const detail = event.detail
        const path = location.pathname
        const dialogOpen = document.querySelector('#directory') !== null
        const sessionView = document.querySelector('.conversation-pane')?.dataset.sessionView ?? null
        const companionPanel = document.querySelector('#session-companion-panel, .team-control__panel')
        const companionOpen = Boolean(companionPanel && !companionPanel.hasAttribute('inert'))
        const teamWorkspace = !!document.querySelector('[data-ops-workspace="team"]')?.getClientRects().length
        const usageDock = Boolean(companionPanel?.querySelector('.usage-dock')?.getClientRects().length)
        const composerEl = document.querySelector('.composer-resident:not([inert]) .composer__actions')
        const composerReady = Boolean(composerEl && composerEl.getClientRects().length > 0)
        window.__screenEvents.push({ detail, path, dialogOpen, sessionView, companionOpen, teamWorkspace, usageDock, composerReady })
      })
    })()`)

    for (let screen = 1; screen <= 135; screen++) {
      const before = await page.evaluate(`window.__screenEvents.length`, decodeNumber)
      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: ${screen} }))`)
      await until(page, `window.__screenEvents.length > ${before}`, `ycoding-screen event for screen ${screen}`, 240)
    }

    const events = await page.evaluate(`window.__screenEvents`, decodeEventList)
    expect(events.map((item) => item.detail)).toEqual(Array.from({ length: 135 }, (_, index) => index + 1))
    expect(new Set(events.map((item) => item.detail)).size).toBe(135)
    expect(events.every((item) => !item.dialogOpen)).toBe(true)

    const byScreen = new Map(events.map((item) => [item.detail, item]))
    expect(byScreen.get(1)?.path).toBe("/remote/session")
    expect(byScreen.get(1)?.sessionView).toBe("focus")
    expect(byScreen.get(2)?.sessionView).toBe("board")
    expect(byScreen.get(3)?.sessionView).toBe("timeline")
    expect(byScreen.get(4)?.path).toBe("/remote/session")
    expect(byScreen.get(4)?.companionOpen).toBe(true)
    expect(byScreen.get(6)?.path).toBe("/remote/session")
    expect(byScreen.get(6)?.companionOpen).toBe(true)
    expect(byScreen.get(7)?.path).toBe("/remote/projects")
    expect(byScreen.get(8)?.teamWorkspace).toBe(true)
    expect(byScreen.get(13)?.companionOpen).toBe(true)
    expect(byScreen.get(14)?.companionOpen).toBe(true)
    expect(byScreen.get(16)?.path).toBe("/remote/session")
    expect(byScreen.get(16)?.usageDock).toBe(true)
    expect(byScreen.get(17)?.path).toBe("/remote/session")
    expect(byScreen.get(17)?.usageDock).toBe(true)
    expect(byScreen.get(18)?.sessionView).toBe("focus")
    expect(byScreen.get(21)?.companionOpen).toBe(true)
    expect(byScreen.get(22)?.companionOpen).toBe(true)
    expect(byScreen.get(34)?.composerReady).toBe(true)
    expect(byScreen.get(35)?.composerReady).toBe(true)
    expect(byScreen.get(71)?.path).toBe("/remote/sessions")
    expect(byScreen.get(72)?.path).toBe("/remote")
    expect(byScreen.get(81)?.path).toBe("/remote/workspaces")
    expect(byScreen.get(96)?.companionOpen).toBe(true)
    expect(byScreen.get(97)?.companionOpen).toBe(true)
    expect(byScreen.get(98)?.companionOpen).toBe(true)
    expect(byScreen.get(99)?.sessionView).toBe("board")
    expect(byScreen.get(100)?.sessionView).toBe("focus")
    for (const screen of [117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127, 128, 129]) {
      expect(byScreen.get(screen)?.path).toBe("/remote/usage")
    }
    expect(byScreen.get(135)?.sessionView).toBe("focus")
  } finally {
    await page.close()
  }
}, 90_000)

test("screens 49-63 and 101-111 route to /remote/settings and dispatch ycoding-screen", async () => {
  const page = await open()
  try {
    await page.evaluate(`(() => {
      window.__settingsScreenEvents = []
      window.addEventListener('ycoding-screen', (event) => {
        if (!(event instanceof CustomEvent)) return
        window.__settingsScreenEvents.push({ detail: event.detail, path: location.pathname })
      })
    })()`)

    const targets = [
      ...Array.from({ length: 15 }, (_, index) => index + 49),
      ...Array.from({ length: 11 }, (_, index) => index + 101),
    ]
    for (const screen of targets) {
      const before = await page.evaluate(`window.__settingsScreenEvents.length`, decodeNumber)
      await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: ${screen} }))`)
      await until(page, `window.__settingsScreenEvents.length > ${before}`, `ycoding-screen event for screen ${screen}`, 200)
    }
    await until(page, `location.pathname === '/remote/settings'`, "settings pathname", 120)

    const events = await page.evaluate(`window.__settingsScreenEvents`, decodeSimpleEventList)
    expect(events.map((item) => item.detail)).toEqual(targets)
    expect(await page.evaluate(`document.querySelector('#checkBar') === null`)).toBe(true)
    for (const screen of targets) {
      expect(events.find((item) => item.detail === screen)?.path).toBe("/remote/settings")
    }
  } finally {
    await page.close()
  }
}, 45_000)

test("workspace display binds startup, panel side and rebound shortcuts in the real shell", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&sessionView=board`)
    await until(page, `document.querySelector('#session-companion-panel') !== null`, "companion auto-open at launch")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel').getAttribute('data-edge')`)).toBe("right")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel [role="tab"][aria-selected="true"]')?.textContent?.trim()`)).toBe("Context")

    await page.evaluate(`localStorage.setItem('ycoding.workspace.display.v3', JSON.stringify({ side: 'left', startup: false, accent: 'Mint', density: 'Comfortable', size: 'Default', keys: { commands: 'Mod+Shift+J', new: 'Mod+Shift+N', settings: 'Mod+Shift+O', focus: 'Mod+Shift+F' } }))`)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&sessionView=board`)
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'board'`, "board view loaded with startup false")
    await Bun.sleep(150)
    expect(await page.evaluate(`document.querySelector('#session-companion-panel') === null`)).toBe(true)

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding:open-companion', { detail: 'context' }))`)
    await until(page, `document.querySelector('#session-companion-panel')?.getAttribute('data-edge') === 'left'`, "companion docked left from preference")

    await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'F', metaKey: true, shiftKey: true, bubbles: true, cancelable: true }))`)
    await until(page, `document.querySelector('.conversation-pane')?.dataset.sessionView === 'focus'`, "rebound focus shortcut")

    await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'O', metaKey: true, shiftKey: true, bubbles: true, cancelable: true }))`)
    await until(page, `location.pathname === '/remote/settings'`, "rebound settings shortcut")

    await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'J', metaKey: true, shiftKey: true, bubbles: true, cancelable: true }))`)
    await until(page, `document.querySelector('.overlay--command-palette') !== null`, "rebound commands shortcut")
    await page.pressEscape()
    await until(page, `document.querySelector('.overlay--command-palette') === null`, "command palette closed")

    await page.evaluate(`document.dispatchEvent(new KeyboardEvent('keydown', { key: 'N', metaKey: true, shiftKey: true, bubbles: true, cancelable: true }))`)
    await until(page, `location.pathname === '/remote'`, "rebound new session shortcut")
  } finally {
    await page.evaluate(`localStorage.removeItem('ycoding.workspace.display.v3')`)
    await page.close()
  }
}, 45_000)

test("screens 81, 87, 112, 115 and team ops 8-13, 39 wire real routes and explicit voice/Mac panels", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1440, 900)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&team=two&acceptedPreview=1&sessionView=focus&details=folded`)
    await until(page, `document.querySelector('.conversation-pane') !== null`, "conversation pane mounted")

    expect(await page.evaluate(`document.querySelector('.voice-conversation') === null && document.querySelector('.mac-setup') === null`)).toBe(true)

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 81 }))`)
    await until(page, `location.pathname === '/remote/workspaces'`, "screen 81 workspaces route")

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 87 }))`)
    await until(page, `location.pathname === '/remote/session' && document.querySelector('.app--office') !== null`, "screen 87 office presentation")

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 112 }))`)
    await until(page, `document.querySelector('.voice-conversation') !== null`, "screen 112 voice conversation modal")
    await page.evaluate(`[...document.querySelectorAll('.voice-conversation button')].find(b => b.textContent.trim() === 'Use text')?.click()`)
    await until(page, `document.querySelector('.voice-conversation') === null`, "voice conversation closed via Use text")

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 115 }))`)
    await until(page, `document.querySelector('.mac-setup') !== null`, "screen 115 Mac setup modal")
    await page.pressEscape()
    await until(page, `document.querySelector('.mac-setup') === null`, "Mac setup closed on Escape")

    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 8 }))`)
    await until(page, `document.querySelector('[data-ops-workspace="team"] .team-ops') !== null`, "screen 8 team ops view")
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 39 }))`)
    await until(page, `document.querySelector('[data-ops-workspace="team"] [role="menu"], [data-ops-workspace="team"] .team-ops__machine-menu') !== null`, "screen 39 machine filter open")
    await page.evaluate(`window.dispatchEvent(new CustomEvent('ycoding-navigate', { detail: 13 }))`)
    await until(page, `document.querySelector('#session-companion-panel')?.getClientRects().length > 0`, "screen 13 dock")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel h2')?.textContent`)).toBe("Running")
    await until(page, `!!document.querySelector('.quick-dock [data-shell-id="sh_team"]')`, "owned running shell")
    expect(await page.evaluate(`document.querySelector('.quick-dock nav [aria-current=page]')?.textContent`)).toBe("Running")
    expect(await page.evaluate(`document.querySelectorAll('.quick-dock__event').length`)).toBe(0)
    await page.evaluate(`document.querySelector('.quick-dock nav button').click()`)
    await until(page, `!!document.querySelector('.quick-dock__event')`, "Activity from Running")
    await page.evaluate(`document.querySelector('.quick-dock nav button:nth-child(2)').click()`)
    await until(page, `document.querySelector('.quick-dock nav [aria-current=page]')?.textContent === 'Running'`, "return to Running")
    await page.evaluate(`document.querySelector('.quick-dock [data-shell-id="sh_team"] button').click()`)
    await until(page, `!!document.querySelector('[data-ops-workspace="shells"] .team-ops__detail')`, "selected shell details")
  } finally {
    await page.close()
  }
}, 45_000)

test("signed-out review keeps navigation local, restores the opener and never starts sign-in", async () => {
  const page = await browser.openPage()
  try {
    await page.setViewport(1363, 936)
    await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?account=signedout#screen/65`)
    await until(page, `!!document.querySelector('.sign-in__provider')`, "sign-in")
    const signedOutRoute = await page.evaluate(`location.pathname + location.search`)
    expect(await page.evaluate(`document.querySelector('#checkBar strong')?.textContent ?? ''`)).toBe("Sign in")
    expect(await page.evaluate(`document.querySelector('.sign-in__panel').getBoundingClientRect().height`, decodeNumber)).toBeCloseTo(347, 0)
    await page.evaluate(`document.querySelector('.sign-in__bar [aria-label="Screen index"]').focus(); document.activeElement.click()`)
    await until(page, `document.querySelector('#directory')?.open === true`, "signed-out index")
    expect(await page.evaluate(`document.querySelectorAll('#directory .jump-to').length`, decodeNumber)).toBe(135)
    await page.pressKey("Escape", "Escape", 27)
    await until(page, `document.activeElement.getAttribute('aria-label') === 'Screen index'`, "return to header")
    await page.evaluate(`document.querySelector('#checkBar [data-action="next"]').click()`)
    await until(page, `location.hash === '#screen/66' && document.querySelector('#checkBar strong')?.textContent === 'Workspace invitation'`, "invitation prerequisite")
    expect(await page.evaluate(`location.pathname + location.search`)).toBe(signedOutRoute)
    expect(await page.evaluate(`document.querySelector('.sign-in__content [role="status"]')?.textContent ?? ''`)).toContain("Workspace invitation")
    await page.evaluate(`document.querySelector('#checkBar [data-action="exit"]').click()`)
    await until(page, `!document.querySelector('#checkBar')`, "end review")
    expect(await page.evaluate(`document.querySelector('.sign-in__provider') !== null`)).toBe(true)
  } finally { await page.close() }
}, 30_000)

test("a full browser store leaves review marks unchanged and accepts a retry once space is available", async () => {
  const page = await open()
  try {
    await page.evaluate(`document.querySelector('#opsNav .index-launch').click()`)
    await until(page, `document.querySelector('#directory')?.open`, "review dialog")
    const check = `document.querySelector('#directory .screen-check[data-screen="135"]')`
    const original = await page.evaluate(`${check}.getAttribute('aria-pressed')`)
    await page.evaluate(`(() => {
      for (let n = 2 ** 20; n > 0; n = Math.floor(n / 2)) {
        const key = 'quota-test-' + n
        let block = ''
        for (;;) {
          block += 'x'.repeat(n)
          try { localStorage.setItem(key, block) } catch (e) { if (e.name !== 'QuotaExceededError') throw e; break }
        }
      }
      ${check}.click()
    })()`)
    expect(await page.evaluate(`${check}.getAttribute('aria-pressed')`)).toBe(original)
    expect(await page.evaluate(`document.querySelector('#directory [role="alert"]')?.textContent`)).toContain("could not be saved")
    await page.evaluate(`Object.keys(localStorage).filter(k => k.startsWith('quota-test-')).forEach(k => localStorage.removeItem(k))`)
    await page.evaluate(`${check}.click()`)
    expect(await page.evaluate(`${check}.getAttribute('aria-pressed')`)).not.toBe(original)
    expect(await page.evaluate(`document.querySelector('#directory [role="alert"]') === null`)).toBe(true)
    await page.evaluate(`${check}.click()`)
  } finally {
    await page.evaluate(`Object.keys(localStorage).filter(k => k.startsWith('quota-test-')).forEach(k => localStorage.removeItem(k))`)
    await page.close()
  }
}, 30_000)

test("the review directory fits three wide columns or one touch column at reference widths", async () => {
  const page = await open(1363, 936)
  try {
    await page.evaluate(`document.querySelector('#opsNav .index-launch').click()`)
    await until(page, `document.querySelector('#directory')?.open`, "review dialog")
    await page.evaluate(`Promise.all(document.getElementById('directory').getAnimations().map(a => a.finished)).then(() => true)`)
    for (const [width, height, expected] of [[1363, 936, [926, 861, 85, 275, 35, 65]], [950, 816, [903, 751, 85, 268, 35, 65]], [375, 812, [337, 747, 117, 299, 42, 65]]] as const) {
      await page.setViewport(width, height)
      expect(await page.evaluate(`(() => {
        const rect = selector => document.querySelector('#directory ' + selector).getBoundingClientRect()
        const dialog = document.querySelector('#directory').getBoundingClientRect()
        return [dialog.width, dialog.height, rect('.index-head').height, rect('.screen-link').width, rect('.screen-link').height, rect('.review-foot').height].map(Math.round).join(',')
      })()`)).toBe(expected.join(","))
    }
  } finally {
    await page.close()
  }
}, 30_000)

test("a connected new chat offers all three views and opens Context only at desktop widths without creating a Session", async () => {
  for (const width of [780, 779]) {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, 816)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&noSelection=1&acceptedPreview=1`)
      await until(page, `!!document.querySelector('.new-session-composer textarea')`, "empty composer")
      expect(await page.evaluate(`Array.from(document.querySelectorAll('.atelier-tabs [role=tab]'), tab => tab.textContent.trim())`)).toEqual(["Board", "Focus", "Timeline"])
      expect(await page.evaluate(`document.querySelector('#session-companion-panel [role=tab][aria-selected=true]')?.textContent.trim() ?? null`)).toBe(width === 780 ? "Context" : null)
      if (width === 780) {
        const dock = `document.querySelector('#session-companion-panel')`
        await until(page, `${dock}?.getAnimations().length === 0`, "settled dock")
        const measure = `(() => {
          const panel = ${dock}.getBoundingClientRect()
          const content = document.querySelector('.workspace__scroll').getBoundingClientRect()
          return [panel.width, panel.right, content.right]
        })()`
        expect(await page.evaluate(measure)).toEqual([351, 780, 429])
        await page.setViewport(1363, 936)
        await until(page, `${dock}.getBoundingClientRect().width === 358`, "default width restored")
        expect(await page.evaluate(measure)).toEqual([358, 1363, 1005])
        await page.evaluate(`${dock}.querySelector('[role=separator]').dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }))`)
        expect(await page.evaluate(measure)).toEqual([383, 1363, 980])
      }
      await page.evaluate(`document.querySelector('#atelier-tab-board').click()`)
      await until(page, `document.querySelector('#atelier-tab-board')?.getAttribute('aria-selected') === 'true'`, "empty board")
      expect(await page.evaluate(`document.querySelector('#atelier-tab-board')?.getAttribute('aria-controls') === document.querySelector('.new-session-composer')?.closest('[role=tabpanel]')?.id`)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport().map(item=>item.operation)`)).toEqual([])
    } finally { await page.close() }
  }
}, 30_000)

test("switching between the three workspace views keeps the same centered draft and 22px card", async () => {
  const page = await open(1363, 936)
  try {
    await until(page, `document.querySelector('.composer-resident .composer__input:not(:disabled)') !== null`, "live draft")
    await page.evaluate(`(() => {
      const input = document.querySelector('.composer-resident .composer__input')
      input.value = 'Keep this draft'
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })()`)
    for (const width of [1363, 950, 375]) {
      await page.setViewport(width, 816)
      for (const view of ["board", "timeline", "focus"]) {
        await page.evaluate(`document.querySelector('#atelier-tab-${view}').click()`)
        await until(page, `!!document.querySelector('.conversation-pane[data-session-view="${view}"]')`, view)
        await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`)
        const geometry = await page.evaluate(`(() => {
          const card = document.querySelector('.composer-resident .composer__body')
          const composer = card.closest('.composer').getBoundingClientRect()
          const box = card.getBoundingClientRect()
          return [Math.round(box.width - Math.min(composer.width * .91, 850)), Math.round(box.left + box.width / 2 - composer.left - composer.width / 2), getComputedStyle(card).borderRadius, card.querySelector('textarea').value]
        })()`)
        expect(geometry, `${view} at ${width}`).toEqual([0, 0, "22px", "Keep this draft"])
      }
    }
    expect(await page.evaluate(`window.remoteMutationReport().map(item => item.operation)`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("a selected Session opens Tool breakdown in the real Context dock and can compare subagents without submitting", async () => {
  const page = await open(1363, 936, "#screen/15")
  try {
    await until(page, `!!document.querySelector('#companion-context:not([hidden])')`, "Context dock")
    const panel = `document.querySelector('#companion-context')`
    expect(await page.evaluate(`${panel}.querySelectorAll('.focus-ring').length`)).toBe(1)
    await until(page, `!!${panel}.querySelector('.focus-context__breakdown-row[aria-expanded=true]')`, "expanded tools")
    expect(await page.evaluate(`${panel}.querySelector('.focus-context__breakdown-row[aria-expanded=true]').innerText`)).toMatch(/tool/i)
    await page.evaluate(`${panel}.querySelector('.focus-context__compare').click()`)
    await until(page, `!!document.querySelector('[data-ops-view="team"], [data-ops-view="tree"]')`, "Team view")
    expect(await page.evaluate(`window.remoteMutationReport().map(item => item.operation)`)).toEqual([])
  } finally { await page.close() }
}, 30_000)

test("voice review links show the requested Settings page without starting a call or opening a second dialog", async () => {
  const page = await open(1363, 936)
  try {
    for (const screen of [28, 29, 30, 46]) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `!!document.querySelector('[data-voice-screen="${screen}"]')?.getClientRects().length`, `voice page ${screen}`)
      expect(await page.evaluate(`document.querySelector('dialog[open], .voice-conversation') === null`)).toBe(true)
    }
    expect(await page.evaluate(`window.remoteMutationReport().map(item => item.operation)`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("leaving meeting recap and source selection reveals the requested page without recording or changing providers", async () => {
  const page = await open(1363, 936)
  try {
    await page.evaluate(`window.reviewFailures = []; window.addEventListener('error', e => window.reviewFailures.push(e.message))`)
    for (const [screen, selector] of [[27, '[data-meeting-screen="recap"]'], [28, '[data-voice-screen="28"]'], [29, '[data-voice-screen="29"]'], [42, '[data-meeting-screen="sources"]'], [67, '.settings .defs'], [68, '#machine-settings']] as const) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `!!document.querySelector('#checkBar [data-action=screens]')?.textContent.includes(' ${screen} / 135')`, `screen ${screen}`)
      await page.evaluate(`new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true))))`)
      expect(await page.evaluate(`window.reviewFailures`)).toEqual([])
      await until(page, `!!document.querySelector(${JSON.stringify(selector)})?.getClientRects().length`, `visible ${selector}`)
      if (screen !== 27 && screen !== 42) await until(page, `!document.querySelector('.meeting-page-host')`, "meeting unmounted")
      expect(await page.evaluate(`location.hash`)).toBe(`#screen/${screen}`)
    }
    expect(await page.evaluate(`window.remoteMutationReport().map(item => item.operation)`)).toEqual([])
  } finally { await page.close() }
}, 45_000)


test("unmatched answer jumps give relevant guidance once and clear it on the next navigation", async () => {
  const page = await open()
  try {
    for (const [screen, hint] of [[18, "3D assembly"], [19, "rollout"], [45, "update"]] as const) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `document.querySelector('#checkBar')?.textContent?.includes('${screen} / 135')`, `review ${screen}`)
      expect(await page.evaluate(`Array.from(document.querySelectorAll('.conversation-pane [role=status]')).filter(el => el.getClientRects().length && el.textContent.includes('${hint}')).length`, decodeNumber)).toBe(1)
    }
    await page.evaluate(`location.hash = '#screen/1'`)
    await until(page, `document.querySelector('#checkBar')?.textContent?.includes('1 / 135')`, "back to Focus")
    expect(await page.evaluate(`document.querySelector('.conversation-pane')?.innerText.includes('interrupted or failed')`)).toBe(false)
  } finally {
    await page.close()
  }
}, 30_000)

test("usage stays beside the open conversation until All reports is chosen", async () => {
  const page = await open()
  try {
    for (const [screen, range, metric] of [[16, "7 days", "Tokens"], [17, "4 weeks", "Cost"]] as const) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `document.querySelector('#checkBar')?.textContent?.includes('${screen} / 135')`, `review ${screen}`)
      await until(page, `document.querySelector('.usage-dock')?.getClientRects().length > 0`, "usage")
      expect(await page.evaluate(`location.pathname`)).toBe("/remote/session")
      expect(await page.evaluate(`Array.from(document.querySelectorAll('#session-companion-panel .usage-dock [aria-pressed=true]')).map(el => el.textContent.trim())`, decodeArray(decodeString))).toEqual([range, metric])
      expect(await page.evaluate(`document.querySelector('.conversation-pane').getClientRects().length > 0`)).toBe(true)
    }
    await page.evaluate(`document.querySelector('#session-companion-panel .usage-dock__all-reports').click()`)
    await until(page, `location.pathname === '/remote/usage' && document.querySelector('.usage-head')?.getClientRects().length > 0`, "full usage reports")
  } finally {
    await page.close()
  }
}, 30_000)

test("workspace file navigation opens search and returning to Changes restores the diff controls", async () => {
  const page = await open()
  try {
    await page.evaluate(`location.hash = '#screen/96'`)
    await until(page, `document.querySelector('#session-companion-panel #companion-changes:not([hidden])')?.getClientRects().length > 0`, "changes panel")
    expect(await page.evaluate(`Boolean(document.querySelector('#companion-changes [aria-label="Search workspace files"]')?.getClientRects().length)`)).toBe(true)
    await page.evaluate(`location.hash = '#screen/21'`)
    await until(page, `document.querySelector('#checkBar')?.textContent?.includes('21 / 135')`, "changes")
    expect(await page.evaluate(`document.querySelector('#companion-changes').innerText.includes('Entire Session')`)).toBe(true)
    expect(await page.evaluate(`Boolean(document.querySelector('#companion-changes [aria-label="Search workspace files"]')?.getClientRects().length)`)).toBe(false)
  } finally {
    await page.close()
  }
}, 30_000)

test("quick panels keep the conversation mounted and their full destinations remain separate", async () => {
  const page = await open()
  try {
    for (const [screen, action, path] of [[4, "Session library", "/remote/sessions"], [6, "All settings", "/remote/settings"]] as const) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `document.querySelector('#checkBar')?.textContent?.includes('${screen} / 135')`, `review ${screen}`)
      expect(await page.evaluate(`Boolean(document.querySelector('.conversation-pane')?.getClientRects().length && Array.from(document.querySelectorAll('#session-companion-panel button')).some(el => el.innerText.trim() === '${action}'))`)).toBe(true)
      expect(await page.evaluate(`Array.from(document.querySelectorAll('#session-companion-panel h2')).filter(el => el.getClientRects().length).map(el => el.innerText)`, decodeArray(decodeString))).toEqual([screen === 4 ? "Sessions" : "Settings"])
      await page.evaluate(`Array.from(document.querySelectorAll('#session-companion-panel button')).find(el => el.innerText.trim() === '${action}').click()`)
      await until(page, `location.pathname === '${path}'`, action)
    }
    await page.evaluate(`location.hash = '#screen/5'`)
    await until(page, `document.querySelector('#session-companion-panel')?.innerText.includes('Recent activity')`, "recent activity")
    expect(await page.evaluate(`document.querySelector('#session-companion-panel').innerText.includes('Background tasks')`)).toBe(true)
  } finally {
    await page.close()
  }
}, 30_000)

test("artifacts open a local chooser beside the conversation without submitting files", async () => {
  const page = await open()
  try {
    await page.evaluate(`location.hash = '#screen/20'`)
    await until(page, `document.querySelector('#checkBar')?.textContent?.includes('20 / 135')`, "review artifacts")
    expect(await page.evaluate(`Boolean(document.querySelector('#session-companion-panel [aria-label="Local previews"] input[type=file]'))`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('.conversation-pane').getClientRects().length > 0`)).toBe(true)
  } finally {
    await page.close()
  }
}, 30_000)

test("project destinations open from a conversation and leave creation when switching to a report", async () => {
  const page = await open()
  try {
    for (const [screen, title] of [[82, "New project"], [83, "Project Home"], [84, "Project members"], [85, "Project settings"], [86, "Swarm board"], [7, "Projects"]] as const) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `document.querySelector('#checkBar')?.textContent?.includes('${screen} / 135') && document.querySelector('.projects h1')?.getClientRects().length > 0`, `open ${screen}`)
      expect(await page.evaluate(`document.querySelector('.projects h1').innerText.trim()`)).toBe(title)
    }
  } finally {
    await page.close()
  }
}, 30_000)

const jumpAudio = async (page: Page, screen: number, selector: string) => {
  await page.evaluate(`location.hash = '#screen/${screen}'`)
  await until(page, `document.querySelector('#checkBar')?.innerText.includes('${screen} / 135') && !!document.querySelector(${JSON.stringify(selector)})?.getClientRects().length`, `screen ${screen} ready`)
  await page.evaluate(`document.fonts.ready.then(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve(true)))))`)
}

for (const [width, height, rail, voice] of [[1363, 936, 300, 1044], [950, 816, 240, 884], [375, 812, 0, 345]] as const) {
  test(`Audio navigation at ${width}px keeps the v3 header, content and review strip in one frame`, async () => {
    const page = await open(width, height)
    try {
      for (const [screen, selector] of [[23, '.meeting-home'], [24, '.meeting-live-grid'], [25, '[data-meeting-screen=paused]'], [26, '[data-meeting-screen=ask]'], [27, '.meeting-recap'], [28, '[data-voice-screen="28"]'], [113, '.meeting-translation'], [114, '.meeting-empty-view'], [115, '.mac-setup']] as const) {
        await jumpAudio(page, screen, selector)
        const geometry = await page.evaluate(`(() => {
          const target = document.querySelector('${selector}')
          const nav = document.querySelector('nav[aria-label="All pages"]')
          const button = nav?.querySelector('button[aria-current="page"]')
          return {
            head: document.querySelector('.app__head').offsetHeight,
            footer: document.querySelector('#checkBar').offsetHeight,
            redundant: !!document.querySelector('#opsNav,dialog[open],.atelier-tabs')?.getClientRects().length,
            hidden: !!target.closest('[inert]'),
            overflow: document.documentElement.scrollWidth - innerWidth,
            rail: nav?.closest('aside').offsetWidth ?? 0,
            active: button?.textContent.trim(),
            back: !!document.querySelector('[aria-label="All pages"]:not(nav)')?.getClientRects().length,
            width: target.offsetWidth,
            titleTop: document.querySelector('.audio-access .preferences__heading h1')?.getBoundingClientRect().top,
            voiceGridTop: document.querySelector('.audio-voices .voice-page__grid')?.getBoundingClientRect().top,
            controls: document.querySelector('.meeting-controls-card')?.offsetTop,
            sourceRows: new Set([...document.querySelectorAll('.meeting-home .meeting-source-row button')].map(button => button.offsetTop)).size,
          }
        })()`, decodeRecord)
        expect(geometry.head, `screen ${screen}`).toBe(width <= 700 ? 54 : 65)
        expect(geometry.footer).toBe(46)
        expect(geometry.redundant).toBe(false)
        expect(geometry.hidden).toBe(false)
        expect(geometry.overflow).toBe(0)
        expect(geometry.rail).toBe(screen >= 113 ? rail : 0)
        if (screen >= 113) {
          expect(geometry.active).toBe(["Meeting translation", "Meeting without speech", "Mac setup"][screen - 113])
          expect(geometry.back).toBe(!rail)
          expect(Math.round(decodeNumber(geometry.titleTop))).toBe(width === 1363 ? 151 : width === 950 ? 134 : 161)
        }
        if (screen === 23) expect(geometry.sourceRows).toBe(1)
        if (screen === 24) expect(geometry.controls).toBe(width === 1363 ? 99 : width === 950 ? 78 : 73)
        if (screen === 28) {
          expect(geometry.width).toBe(voice)
          expect(Math.round(decodeNumber(geometry.voiceGridTop))).toBe(width === 1363 ? 223 : width === 950 ? 180 : 231)
        }
      }
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 60_000)
}

test("Audio navigation keeps the selected page, review hash, focused heading and Escape destination synchronized", async () => {
  const page = await open(1363, 936)
  try {
    const at = async (id: number, selector: string) => until(page, `location.hash === '#screen/${id}' && document.querySelector('#checkBar')?.innerText.includes('${id} / 135') && !!document.querySelector('${selector}')?.getClientRects().length`, `review follows ${id}`)
    await jumpAudio(page, 24, '.meeting-live-grid')
    await page.evaluate(`document.querySelector('[aria-label="Translation view"]').click()`)
    await at(113, '.meeting-translation')
    await page.evaluate(`document.querySelector('.meeting-empty-actions button').click()`)
    await at(27, '.meeting-recap')
    await page.pressEscape()
    await at(23, '.meeting-home')
    await page.evaluate(`document.querySelector('.app__head [aria-label="Voice & audio"]').click()`)
    await at(28, '.voice-page')
    await page.pressEscape()
    await at(23, '.meeting-home')
    await jumpAudio(page, 115, '.mac-setup')
    await page.pressKey("/", "Slash", 191, "/")
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Find a page")
    await page.evaluate(`document.activeElement.value='without speech';document.activeElement.dispatchEvent(new Event('input',{bubbles:true}))`)
    await page.pressKey("Enter", "Enter", 13, "\r")
    await at(114, '.meeting-empty-view')
    expect(await page.evaluate(`document.activeElement.textContent.trim()`)).toBe("Meeting without speech")
    await page.evaluate(`document.querySelector('.meeting-empty-actions button').click()`)
    await at(23, '.meeting-home')
    await page.pressEscape()
    await until(page, `!location.hash && !document.querySelector('#checkBar') && !!document.querySelector('#opsNav')?.getClientRects().length`, "return to workspace")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("Audio navigation phone list opens, filters and returns keyboard focus to content", async () => {
  const page = await open(375, 812)
  try {
    await jumpAudio(page, 113, '.meeting-translation')
    await page.evaluate(`document.querySelector('button[aria-label="All pages"]').click()`)
    expect(await page.evaluate(`document.activeElement.getAttribute('aria-label')`)).toBe("Find a page")
    await page.pressEscape()
    expect(await page.evaluate(`document.querySelector('.meeting-translation').offsetWidth`)).toBeGreaterThan(0)
    expect(await page.evaluate(`document.activeElement.textContent`)).toBe("Meeting translation")
    await page.evaluate(`document.querySelector('button[aria-label="All pages"]').click()`)
    await page.evaluate(`[...document.querySelectorAll('nav[aria-label="All pages"] button')].find(b => b.textContent.trim() === 'Mac setup').click()`)
    await until(page, `location.hash === '#screen/115' && !!document.querySelector('.mac-setup')?.offsetWidth`, "Mac setup detail")
    await page.pressEscape()
    await until(page, `!!document.querySelector('#opsNav') && !document.querySelector('.mac-setup')`, "close Mac setup")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("Audio navigation respects workspace menu destinations and does not leave an audio page over Settings", async () => {
  const page = await open()
  try {
    await jumpAudio(page, 23, '.meeting-home')
    await page.evaluate(`document.querySelector('button[aria-label="YCoding menu"]').click()`)
    await until(page, `!!document.querySelector('.overlay--sessions-sheet a[data-destination=settings]')`, "settings link")
    await page.evaluate(`document.querySelector('.overlay--sessions-sheet a[data-destination=settings]').click()`)
    await until(page, `location.pathname === '/remote/settings'`, "settings route")
    expect(await page.evaluate(`document.querySelector('.app').classList.contains('app--audio')`)).toBe(false)
    await until(page, `!!document.querySelector('.preferences__rail')?.offsetWidth`, "visible settings rail")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("Audio navigation returns from voice without losing a meeting link or changing sources", async () => {
  const page = await open()
  try {
    await jumpAudio(page, 23, '.meeting-home')
    await page.evaluate(`document.querySelector('.meeting-home .meeting-source-row button:last-child').click()`)
    await page.evaluate(`(() => { const input = document.querySelector('.meeting-link-editor input'); input.value = 'abc-defg-hij'; input.dispatchEvent(new Event('input', {bubbles:true})); document.querySelector('.meeting-link-editor button').click() })()`)
    await page.evaluate(`document.querySelector('.audio-bar [aria-label="Voice & audio"]').click()`)
    await until(page, `!!document.querySelector('.audio-voices')`, "voice page")
    await page.pressEscape()
    await until(page, `!!document.querySelector('.meeting-home')`, "home restored")
    expect(await page.evaluate(`document.querySelector('.meeting-home .meeting-source-row button:last-child').innerText`)).toContain("Meet attached")
    await page.evaluate(`document.querySelector('.meeting-home .meeting-source-row button:last-child').click()`)
    expect(await page.evaluate(`document.querySelector('.meeting-link-editor input').value`)).toBe("abc-defg-hij")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

for (const width of [1363, 950, 375]) {
  test(`An empty selected Session keeps its draft and opens the actual Board and Timeline at ${width}px`, async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(width, 816)
      await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat&responseProbe=1&sessionView=focus&details=folded`)
      await until(page, `!!document.querySelector('.conversation-pane .session-overview .focus-scenery')`, "verified empty Session", 800)
      const title = await page.evaluate(`document.querySelector('.top-bar__switcher').ariaLabel`, decodeString)
      expect(title).toContain("Stream remote output safely")
      await page.evaluate(`(() => {
        const input = document.querySelector('.composer-resident .composer__input')
        input.value = 'Keep the plan unsent'
        input.dispatchEvent(new Event('input', { bubbles: true }))
      })()`)
      for (const [view, selector] of [["board", ".canvas .board-controls"], ["timeline", ".timeline-view"], ["focus", ".session-overview .focus-scenery"]] as const) {
        await page.evaluate(`document.querySelector('#atelier-tab-${view}').click()`)
        await until(page, `!!document.querySelector('.conversation-pane[data-session-view=${view}]')`, `${view} selected`)
        expect(await page.evaluate(`(() => {
          const pane = document.querySelector('.conversation-pane')
          const tab = document.querySelector('.atelier-tabs [aria-selected=true]')
          return [!!pane.querySelector('${selector}')?.getClientRects().length, tab.id, tab.getAttribute('aria-controls') === pane.id,
            pane.getAttribute('aria-labelledby') === tab.id, document.querySelector('.top-bar__switcher').ariaLabel,
            document.querySelector('.composer-resident .composer__input').value, !!document.querySelector('#opsNav')?.offsetHeight]
        })()`)).toEqual([true, `atelier-tab-${view}`, true, true, title, "Keep the plan unsent", true])
      }
      expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
    } finally { await page.close() }
  }, 45_000)
}

test("Audio navigation leaves the browser history and check strip in sync on Back and Forward", async () => {
  const page = await open(950, 816)
  try {
    await jumpAudio(page, 23, '.meeting-home')
    await jumpAudio(page, 115, '.mac-setup')
    await page.evaluate(`history.back()`)
    await until(page, `location.hash === '#screen/23' && !!document.querySelector('.meeting-home')`, "meeting home after Back")
    await page.evaluate(`history.back()`)
    await until(page, `!location.hash`, "workspace history entry")
    expect(await page.evaluate(`!document.querySelector('#checkBar') && !!document.querySelector('#opsNav')?.offsetWidth`)).toBe(true)
    await page.evaluate(`history.forward()`)
    await until(page, `document.querySelector('#checkBar')?.innerText.includes('23 / 135') && !!document.querySelector('.meeting-home')`, "meeting home after Forward")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 45_000)

test("Files (#96-100) and Usage reports (#117-129) omit the 51px #opsNav bar while keeping workspace navigation and #checkBar intact", async () => {
  const page = await open(1363, 936)
  try {
    expect(await page.evaluate(`!document.querySelector('#checkBar') && document.querySelector('#opsNav')?.offsetHeight === 51`)).toBe(true)
    for (const screen of [96, 100, 117, 129]) {
      await page.evaluate(`location.hash = '#screen/${screen}'`)
      await until(page, `document.querySelector('#checkBar')?.innerText.includes('${screen} / 135') && document.querySelector('#opsNav') === null`, `screen ${screen} omits opsNav`)
      const geometry = await page.evaluate(`({
        head: Math.round(document.querySelector('.app__head').getBoundingClientRect().height),
        mainTop: Math.round(document.querySelector('#remote-main').getBoundingClientRect().top),
        checkBar: Math.round(document.querySelector('#checkBar').getBoundingClientRect().height),
      })`, decodeRecord)
      expect(geometry).toEqual({ head: 65, mainTop: 65, checkBar: 46 })
    }
    await page.evaluate(`document.querySelector('#checkBar [data-action="exit"]').click()`)
    await until(page, `!location.hash && !document.querySelector('#checkBar')`, "exit review clears checkBar")
    expect(await page.evaluate(`window.remoteMutationReport()`)).toEqual([])
  } finally { await page.close() }
}, 45_000)
