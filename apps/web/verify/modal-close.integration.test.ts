import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { caseLimit, launchBrowser, serving, until, type Page } from "./cdp"
import { current, editor, element, idle, named, point, ready, screen, searchBox, tap, typeText } from "./phone-connected-actions"

const port = 4683
const origin = `http://127.0.0.1:${port}`
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: Bun.Subprocess
let browser: Awaited<ReturnType<typeof launchBrowser>>

beforeAll(async () => {
  server = Bun.spawn(["node_modules/.bin/vite", "--host", "127.0.0.1", "--port", String(port), "--strictPort"], {
    cwd: new URL("..", import.meta.url).pathname,
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  await serving(`${origin}/verify/remote.html`)
  browser = await launchBrowser(browserPath, 390, 844)
}, 90_000)

afterAll(async () => {
  try { await browser?.close() } finally {
    server?.kill()
    if (server) await server.exited
  }
}, 30_000)

type Theme = "light" | "dark"
const run = '.phone__header [aria-label="Run details"]'
const sheet = 'dialog[open].phone-sheet[aria-label="Run details"]'
const worker = `${sheet} [data-task-id="ses_child"] button`
const team = '[aria-label="Open Team"][aria-controls="session-companion-panel"]'
const panel = '#session-companion-panel:not([aria-hidden="true"]):not([inert])'
const cancel = `${panel} .team-view__task[data-session-id="ses_child"] [data-action="cancel"]`
const confirmation = 'dialog[open][aria-label="Cancel subagent"]'
const tip = '[role="tooltip"]'
const phone = { width: 390, height: 844, coarse: true, mobile: true }
const short = { width: 768, height: 560, coarse: true, mobile: true }
const compact = { width: 768, height: 600, coarse: true, mobile: false }
const tablet = { width: 768, height: 1024, coarse: false, mobile: false }

async function capture(page: Page, name: string) {
  const dir = process.env.YCODING_WEB_CAPTURE_DIR
  if (dir) await Bun.write(`${dir}/modal-close-${name}.png`, Buffer.from(await page.screenshot(), "base64"))
}

async function workspace(view: typeof phone, theme: Theme, exercise: (page: Page) => Promise<void>) {
  const page = await browser.openPage()
  try {
    if (view.mobile) await page.setMobileViewport(view.width, view.height)
    if (!view.mobile) await page.setViewport(view.width, view.height)
    await page.setCoarsePointer(view.coarse)
    await ready(page, `${origin}/verify/remote.html?view=chat&team=two&theme=${theme}`)
    await page.evaluate(`document.querySelector('.fixture__banner')?.remove(); document.querySelector('.fixture__controls')?.remove()`)
    await idle(page)
    expect(await page.evaluate(`({ theme: document.documentElement.dataset.theme, width: innerWidth, height: innerHeight,
      coarse: matchMedia('(pointer: coarse)').matches, mobile: !!document.querySelector('.phone[data-phone-screen="focus"]'),
      wide: !!document.querySelector('.top-bar'), session: new URLSearchParams(location.search).get('session_id') })`))
      .toEqual({ ...view, theme, wide: !view.mobile, session: "ses_fixture" })
    const before = await page.evaluate(`[location.href, performance.timeOrigin]`)
    await exercise(page)
    await idle(page)
    expect(await page.evaluate(`[location.href, performance.timeOrigin]`)).toEqual(before)
    expect(await page.evaluate(`window.remoteMutationReport().map(entry => entry.operation)`)).toEqual([])
    expect(await page.evaluate(`window.remoteOperationReport().operations['session.subagent.cancel'] ?? 0`)).toBe(0)
  } finally { await page.close() }
}

async function singleClose(page: Page, owner: string, label: string, head: string, minimum = 44) {
  await idle(page)
  expect(await page.evaluate(`(() => {
    const root = ${element(owner)}, header = root.querySelector(${JSON.stringify(head)})
    const buttons = [...root.querySelectorAll('button[aria-label^="Close "]')].filter(button => button.checkVisibility())
    const token = parseFloat(getComputedStyle(document.documentElement).getPropertyValue(${JSON.stringify(minimum === 44 ? "--yc-hit-min" : "--yc-control-h-dense")}))
    const titles = Array.from(header.querySelectorAll('h2, .overlay__title'), title => title.innerText)
    return { titles, names: buttons.map(button => button.ariaLabel), positioned: buttons.every(button => {
      const box = button.getBoundingClientRect()
      return header.lastElementChild === button && box.width >= token && box.height >= token &&
        button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2))
    }), token, focused: root.contains(document.activeElement), modal: root.matches(':modal'),
      extraTeamClose: !!root.querySelector('.team-view__header [aria-label="Close Team"]') }
  })()`), label).toEqual({ titles: [label], names: [`Close ${label}`], positioned: true, token: minimum, focused: true, modal: owner !== panel, extraTeamClose: false })
}

async function keyboardFocus(page: Page, selector: string) {
  await page.pressKey("Tab", "Tab", 9)
  await page.evaluate(`${element(selector)}.focus({preventScroll:true})`)
  expect(await page.evaluate(`(() => {
    const button = ${element(selector)}, style = getComputedStyle(button), probe = document.createElement('span')
    probe.style.color = 'var(--yc-focus)'
    probe.style.boxShadow = 'var(--yc-focus-glow)'
    button.append(probe)
    const color = getComputedStyle(probe).color, glow = getComputedStyle(probe).boxShadow
    probe.remove()
    const outlined = style.outlineStyle !== 'none' && parseFloat(style.outlineWidth) >= 2 && style.outlineColor === color
    return document.activeElement === button && button.matches(':focus-visible') &&
      (${selector === cancel} ? glow.includes(color) && style.boxShadow === glow : outlined)
  })()`), selector).toBe(true)
}

async function openTeam(page: Page, view: typeof phone, focusTrigger = true) {
  const trigger = view.mobile ? run : team
  await until(page, `${element(trigger)}?.checkVisibility()`)
  if (focusTrigger) {
    await keyboardFocus(page, trigger)
    await page.pressKey("Enter", "Enter", 13, "\r")
  }
  if (!focusTrigger) {
    expect(await page.evaluate(`document.activeElement !== ${element(trigger)}`)).toBe(true)
    await page.evaluate(`${element(trigger)}.click()`)
  }
  if (view.mobile) {
    await until(page, `Boolean(${element(worker)})`)
    await singleClose(page, sheet, "Run details", ".phone-sheet__head")
    expect(await page.evaluate(`Array.from(document.querySelectorAll('${sheet} .phone-worker'), row => row.dataset.taskId)`)).toEqual(["ses_child", "ses_second"])
    expect(await page.evaluate(`!!${element(team)} || !!${element(panel)} || !!${element(tip)}`)).toBe(false)
    return
  }
  await until(page, `${element(cancel)}?.disabled === false`)
  await singleClose(page, panel, "Session companion", ".reader-panel__bar", view.coarse ? 44 : 36)
  expect(await page.evaluate(`[${element(team)}.ariaExpanded, document.activeElement.id, !!document.querySelector('dialog.team-view__sheet, dialog[open]')]`)).toEqual(["true", "companion-tab-activity", false])
}

async function closeTeam(page: Page, view: typeof phone, method: "escape" | "button") {
  const owner = view.mobile ? sheet : panel
  const opener = view.mobile ? run : team
  const close = `${owner} [aria-label="Close ${view.mobile ? "Run details" : "Session companion"}"]`
  if (method === "button") {
    await page.pressKey("Tab", "Tab", 9)
    if (view.coarse) await tap(page, element(close))
    if (!view.coarse) {
      const center = await point(page, element(close))
      await page.mouse("mousePressed", center.x, center.y)
      await page.mouse("mouseReleased", center.x, center.y)
    }
  }
  if (method === "escape") {
    await keyboardFocus(page, close)
    expect(await page.evaluate(`(() => {
      const button = ${element(close)}, tooltip = ${element(tip)}
      return tooltip.textContent === button.ariaLabel && button.getAttribute('aria-describedby') === tooltip.id &&
        tooltip.closest('dialog[open]') === button.closest('dialog[open]')
    })()`)).toBe(true)
    await page.pressEscape()
    await idle(page)
    expect(await page.evaluate(`!${element(tip)} && document.activeElement === ${element(close)} && !document.activeElement.hasAttribute('aria-describedby')`)).toBe(true)
    await page.pressEscape()
  }
  await until(page, `!${element(owner)} && document.activeElement === ${element(opener)}`)
  await idle(page)
  expect(await page.evaluate(`document.activeElement === ${element(opener)} && !document.querySelector('dialog[open]')`)).toBe(true)
  await keyboardFocus(page, opener)
}

const selectWorkspace = 'button[aria-label="Workspace"]'
const picker = 'dialog[open][aria-label="Select workspace"]'

async function fixture(page: Page, theme: Theme) {
  await page.setMobileViewport(390, 844)
  await page.navigate(`${origin}/verify/modal-focus-fixture.html?theme=${theme}`)
  await until(page, `!!${element(selectWorkspace)}`)
  await idle(page)
  expect(await page.evaluate("document.documentElement.dataset.theme")).toBe(theme)
}

describe("one close control per modal", () => {
  for (const theme of ["light", "dark"] as const) {
    test(`icon controls use the focus ring without tone borders in ${theme}`, async () => {
      const page = await browser.openPage()
      try {
        await fixture(page, theme)
        await page.pressKey("Tab", "Tab", 9)
        const report = await page.evaluate(`(() => {
          const focus = getComputedStyle(document.querySelector('[data-focus-role]')).color
          const hueBorder = getComputedStyle(document.querySelector('[data-hue-border]')).color
          return [...document.querySelectorAll('[aria-label="Icon focus variants"] button')].map(button => {
            button.focus()
            const style = getComputedStyle(button)
            const outlined = style.outlineStyle !== 'none' && parseFloat(style.outlineWidth) >= 2
            return { name: button.ariaLabel, visible: button.matches(':focus-visible') && (outlined || style.boxShadow !== 'none'),
              focus: outlined ? style.outlineColor === focus : style.boxShadow.includes(focus),
              hueBorder: style.borderTopStyle !== 'none' && parseFloat(style.borderTopWidth) > 0 && [focus, hueBorder].includes(style.borderTopColor) }
          })
        })()`)
        const names = ["Close fixture", "Open Team", "Zoom in", "Main session", "Jump to latest", "Open task", "Answer task", "Pending model", "Pending agent"]
        expect(report).toEqual(names.map(name => ({ name, visible: true, focus: true, hueBorder: false })))
      } finally { await page.close() }
    }, caseLimit)
  }
  for (const theme of ["light", "dark"] as const) {
    test(`workspace close keeps touch autofocus borderless and keyboard focus visible in ${theme}`, async () => {
      const page = await browser.openPage()
      try {
        await fixture(page, theme)
        await tap(page, element(selectWorkspace))
        await until(page, `!!${element(picker)}`)
        await singleClose(page, picker, "Select workspace", ".overlay__head")
        const close = `${picker} .overlay__close`
        expect(await page.evaluate(`(() => {
          const button = ${element(close)}, style = getComputedStyle(button)
          return { focused: document.activeElement === button, outline: style.outlineStyle, shadow: style.boxShadow }
        })()`)).toEqual({ focused: true, outline: "none", shadow: "none" })
        await capture(page, `focus-${theme}`)
        await keyboardFocus(page, close)
        await page.pressEscape()
        expect(await page.evaluate(`!document.querySelector('dialog[open]') && document.activeElement === ${element(selectWorkspace)}`)).toBe(true)
        await until(page, `!document.querySelector('dialog')`)
        await page.pressKey(" ", "Space", 32)
        expect(await page.evaluate(`document.activeElement === ${element(close)} && getComputedStyle(${element(close)}).outlineStyle !== 'none'`)).toBe(true)
      } finally { await page.close() }
    }, caseLimit)
  }
  test("unknown activation and forced colors keep visible modal focus", async () => {
    for (const forced of [false, true]) {
      const page = await browser.openPage()
      try {
        await page.setForcedColors(forced)
        await fixture(page, "dark")
        expect(await page.evaluate(`matchMedia('(forced-colors: active)').matches`)).toBe(forced)
        await page.evaluate(`${element(selectWorkspace)}.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: ${forced ? 1 : 0} }))`)
        expect(await page.evaluate(`(() => {
          const button = document.querySelector('dialog[open] .overlay__close')
          return document.activeElement === button && getComputedStyle(button).outlineStyle !== 'none'
        })()`)).toBe(true)
      } finally { await page.close() }
    }
  }, caseLimit)

  test("workspace scrim consumes a touch above a real underlying button without confirming a staged choice", async () => {
    const page = await browser.openPage()
    try {
      await fixture(page, "dark")
      const background = element('button[aria-label="Close fixture"]')
      const target = await point(page, background)
      const value = `${element(selectWorkspace)}.innerText`
      expect(await page.evaluate(value)).toBe("Repository one")
      await tap(page, element(selectWorkspace))
      await until(page, `!!${element(picker)}`)
      await idle(page)
      const second = element(`${picker} [role="option"][aria-selected="false"]`)
      const selected = element(`${picker} [role="option"][aria-selected="true"]`)
      await tap(page, second)
      expect(await page.evaluate(`${selected}.innerText`)).toContain("Repository two")
      expect(await page.evaluate(`document.elementFromPoint(${target.x}, ${target.y}) === ${element(picker)}`)).toBe(true)
      await page.evaluate(`window.backgroundClicks = 0; ${background}.addEventListener('click', () => window.backgroundClicks++)`)
      await page.touch("touchStart", target.x, target.y)
      await page.touch("touchCancel")
      await idle(page)
      expect(await page.evaluate(`${selected}.innerText`)).toContain("Repository two")
      await page.touch("touchStart", target.x, target.y)
      await page.touch("touchEnd")
      await until(page, `!document.querySelector('dialog')`)
      await idle(page)
      expect(await page.evaluate(`[window.backgroundClicks, document.activeElement === ${element(selectWorkspace)}, ${value}]`)).toEqual([0, true, "Repository one"])
      await tap(page, element(selectWorkspace))
      await until(page, `!!${selected}`)
      await idle(page)
      expect(await page.evaluate(`${selected}.innerText`)).toContain("Repository one")
      await tap(page, second)
      await tap(page, named("Confirm Selection", picker))
      await until(page, `!document.querySelector('dialog')`)
      expect(await page.evaluate(`[window.backgroundClicks, document.activeElement === ${element(selectWorkspace)}, ${value}]`)).toEqual([0, true, "Repository two"])
    } finally { await page.close() }
  }, caseLimit)

  for (const view of [phone, short, compact]) for (const theme of ["light", "dark"] as const) for (const method of ["button", "escape"] as const) {
    const size = view === compact ? "768×600 wide" : String(view.width)
    test(`Team ${method} at ${size} in ${theme}`, async () => {
      await workspace(view, theme, async page => {
        await openTeam(page, view)
        if (method === "button") await capture(page, `team-${view.width}-${view.height}-${theme}`)
        await closeTeam(page, view, method)
        if (!view.mobile) return
        await tap(page, element(run))
        await until(page, `!!${named("Team & processes", sheet)}`)
        await idle(page)
        await tap(page, named("Team & processes", sheet))
        await current(page, "team")
        expect(await page.evaluate(`Array.from(document.querySelectorAll('.phone__page [data-task-id]'), item => item.dataset.taskId)`)).toEqual(["ses_second", "ses_child"])
        expect(await page.evaluate(`!!${element('dialog[open]')} || !!${element(panel)}`)).toBe(false)
        await page.pressEscape()
        await current(page, "focus")
        expect(await page.evaluate(`document.activeElement === ${element(run)}`)).toBe(true)
      })
    }, caseLimit)
  }

  for (const focused of [true, false]) {
    const name = focused ? "Team confirmation has its own single close and returns focus into Team" : "Escape closes only the top dialog and restores each unfocused opener"
    test(name, async () => {
      await workspace(compact, "light", async page => {
        await openTeam(page, compact, focused)
        await point(page, element(cancel))
        if (focused) await keyboardFocus(page, cancel)
        expect(await page.evaluate(`document.activeElement === ${element(cancel)}`)).toBe(focused)
        await page.evaluate(`${element(cancel)}.click()`)
        await until(page, `!!${element(confirmation)}`)
        await singleClose(page, confirmation, "Cancel subagent", ".overlay__head")
        expect(await page.evaluate(`${element(confirmation)}.innerText`)).toContain("Cancel Fix flaky suite?")
        expect(await page.evaluate(`[document.querySelectorAll('dialog[open]').length, !!${element(tip)}, ${element(confirmation)}.querySelector('[data-action="confirm"]').disabled]`)).toEqual([1, false, false])
        await page.pressEscape()
        expect(await page.evaluate(`!!${element(panel)} && !${element(confirmation)} && document.activeElement === ${element(cancel)}`)).toBe(true)
        await idle(page)
        await closeTeam(page, compact, "escape")
      })
      await workspace(phone, "light", async page => {
        await openTeam(page, phone, focused)
        await tap(page, element(worker))
        await current(page, "agent")
        const stop = '.phone__page [data-task-id="ses_child"] [aria-label="Stop agent"]'
        await until(page, `${element(stop)}?.disabled === false`)
        expect(await page.evaluate(`${element('.phone__page [data-task-id="ses_child"]')}.dataset.revision`)).toBe("1")
        if (focused) await tap(page, element(stop))
        if (!focused) {
          await point(page, element(stop))
          expect(await page.evaluate(`document.activeElement !== ${element(stop)}`)).toBe(true)
          await page.evaluate(`${element(stop)}.click()`)
        }
        await current(page, "stop")
        const review = '.pd-confirm[role="group"][aria-label="Stop general?"]'
        const dismiss = `${review} button[data-cancel]`
        expect(await page.evaluate(`${element(review)}.innerText`)).toContain("ses_child · Revision 1. This cancels the selected worker.")
        expect(await page.evaluate(`Array.from(document.querySelectorAll('${review} button'), b => [b.innerText, b.disabled, b === document.activeElement])`)).toEqual([["Cancel", false, true], ["Stop task", false, false]])
        expect(await page.evaluate(`document.querySelectorAll('.phone__header [aria-label="Back"]').length`)).toBe(1)
        const target = await point(page, element(dismiss))
        expect(Math.min(target.width, target.height)).toBeGreaterThanOrEqual(44)
        if (focused) await capture(page, "stop-agent-review")
        await page.pressEscape()
        await current(page, "agent")
        expect(await page.evaluate(`({ review: !!${element(review)}, focus: document.activeElement.ariaLabel ?? document.activeElement.tagName,
          restored: document.activeElement === ${element(stop)}, task: document.activeElement.closest('[data-task-id]')?.dataset.taskId })`))
          .toEqual({ review: false, focus: "Stop agent", restored: true, task: "ses_child" })
        await page.pressEscape()
        await until(page, `!!${element(sheet)}`)
        await singleClose(page, sheet, "Run details", ".phone-sheet__head")
        expect(await page.evaluate(`document.activeElement === ${element(worker)}`)).toBe(true)
        await page.pressEscape()
        await current(page, "focus")
        expect(await page.evaluate(`!document.querySelector('dialog[open]') && document.activeElement === ${element(run)}`)).toBe(true)
      })
    }, caseLimit)
  }

  test("a full-height 768px tablet keeps the standalone Team panel's single header close", async () => {
    await workspace(tablet, "dark", async page => {
      await openTeam(page, tablet)
      await capture(page, "tablet")
      await closeTeam(page, tablet, "button")
    })
  }, caseLimit)

  test("Team at 768×560 with a fine pointer keeps the compact wide panel and closes by Escape", async () => {
    const view = { ...tablet, height: 560 }
    await workspace(view, "light", async page => {
      await openTeam(page, view)
      await closeTeam(page, view, "escape")
    })
  }, caseLimit)

  test("phone Team preserves the worker, query and opener through browser Back, Forward and Escape", async () => {
    await workspace(phone, "dark", async page => {
      await openTeam(page, phone)
      await tap(page, element(worker))
      await current(page, "agent")
      const find = '.phone__header [aria-label="Find screens"]'
      await tap(page, element(find))
      await current(page, "search")
      const query = "Context window"
      const search = element(searchBox)
      await typeText(page, query)
      const result = element('button[data-destination="context"]')
      await tap(page, result)
      await current(page, "context")
      await page.evaluate("history.back()")
      await until(page, `${screen} === 'search' && document.activeElement === ${search}`)
      expect(await page.evaluate(`${search}.value`)).toBe(query)
      await page.evaluate("history.forward()")
      await until(page, `${screen} === 'context'`)
      await idle(page)
      await page.pressEscape()
      await current(page, "search")
      expect(await page.evaluate(`[${search}.value, document.activeElement === ${search}]`)).toEqual([query, true])
      await page.pressEscape()
      await current(page, "agent")
      expect(await page.evaluate(`document.activeElement === ${element(find)} && !!document.querySelector('.phone__page [data-task-id="ses_child"]')`)).toBe(true)
      await page.pressEscape()
      await until(page, `document.activeElement === ${element(worker)}`)
      await page.pressEscape()
      await until(page, `!${element(sheet)} && document.activeElement === ${element(run)} && !!${element(editor)}`)
    })
  }, caseLimit)

  test("#133 Escape closes a reversed-DOM-order top-layer dialog in one press and keeps Escape for same-modal tooltips", async () => {
    const page = await browser.openPage()
    try {
      await page.setViewport(1024, 768)
      await page.navigate(`${origin}/verify/modal-focus-fixture.html?nestedTooltip=1&theme=dark`)
      const outer = element('#outer-dialog')
      const inner = element('#top-layer-dialog')
      const launcher = '[data-action="open-outer"]'
      const opener = '[data-action="open-inner"]'
      await until(page, `!!${element(launcher)}`)
      expect(await page.evaluate(`Boolean(${inner}.compareDocumentPosition(${outer}) & Node.DOCUMENT_POSITION_FOLLOWING)`)).toBe(true)
      const clickAt = async (selector: string) => {
        const center = await point(page, element(selector))
        await page.mouse("mousePressed", center.x, center.y)
        await page.mouse("mouseReleased", center.x, center.y)
      }
      const showTooltip = async () => {
        const center = await point(page, element(opener))
        await page.mouse("mouseMoved", 2, 2)
        await page.mouse("mouseMoved", center.x, center.y)
        await until(page, `!!${element('#outer-dialog [role="tooltip"]')}`)
        expect(await page.evaluate(`[${element(tip)}.textContent, ${element(opener)}.getAttribute('aria-describedby') === ${element(tip)}.id]`)).toEqual(["Open top dialog", true])
      }
      const state = `({ innerOpen: ${inner}.open, outerOpen: ${outer}.open, tooltipOpen: !!${element(tip)}, focused: document.activeElement?.dataset.action })`
      await clickAt(launcher)
      await until(page, `${outer}.open`)
      await showTooltip()
      await clickAt(opener)
      await until(page, `${inner}.open && document.activeElement?.dataset.action === 'inner-focus'`)
      expect(await page.evaluate(`${inner}.matches(':modal') && ${outer}.matches(':modal')`)).toBe(true)
      await page.pressEscape()
      await until(page, `!${inner}.open && document.activeElement === ${element(opener)}`)
      expect(await page.evaluate(state)).toEqual({ innerOpen: false, outerOpen: true, tooltipOpen: false, focused: "open-inner" })
      await showTooltip()
      await page.pressEscape()
      await idle(page)
      expect(await page.evaluate(state)).toEqual({ innerOpen: false, outerOpen: true, tooltipOpen: false, focused: "open-inner" })
      expect(await page.evaluate(`${element(opener)}.hasAttribute('aria-describedby')`)).toBe(false)
      await page.pressEscape()
      await until(page, `!${outer}.open`)
      expect(await page.evaluate(state)).toEqual({ innerOpen: false, outerOpen: false, tooltipOpen: false, focused: "open-outer" })
    } finally { await page.close() }
  }, caseLimit)
})
