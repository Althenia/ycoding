import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4189
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")

let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined

beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], {
    cwd: import.meta.dir.replace(/\/verify$/, ""),
    env: { ...process.env, YCODING_WEB_VERIFY: "1" },
    stdout: "ignore",
    stderr: "ignore",
  })
  for (let attempt = 0; attempt < 60 && !(await ready()); attempt += 1) await Bun.sleep(100)
  if (!(await ready())) throw new Error("Vite did not start the remote fixture server")
  browser = await launchBrowser(browserPath, 1440, 1200)
  const page = await requireBrowser().openPage()
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?view=chat`)
  await page.evaluate(`new Promise(resolve => { const check = () => document.querySelector('.top-bar__switcher') ? resolve(true) : requestAnimationFrame(check); check() })`)
  await page.close()
}, 60_000)

afterAll(async () => {
  await browser?.close()
  server?.kill()
  if (server) await server.exited
}, 30_000)

describe("remote responsive state behavior", () => {
  test("Office settings follow Office availability, not heading-only CSS", async () => {
    const reports: { readonly width: number; readonly section: boolean; readonly controls: number; readonly text: string; readonly notice: string }[] = []
    for (const width of [390, 768, 1440] as const) {
      const page = await fixture(`scenario=autonomy-goal-notification-settings-${width}#settings/office`, width, "Office")
      try {
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.preferences__heading h1')?.textContent?.trim() === 'Office'`); attempt += 1) await Bun.sleep(50)
        const state = await page.evaluate(`(() => { const section = document.querySelector('.settings__section[aria-labelledby="office-settings"]'); return {
          section: section !== null, controls: [...(section?.querySelectorAll('button') ?? [])].filter(button => button.getClientRects().length && getComputedStyle(button).visibility !== 'hidden').length,
          text: section?.innerText ?? '',
          notice: document.querySelector('.preferences__notice')?.textContent?.trim() ?? '' }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, section: (decodeBoolean)(record["section"]), controls: (decodeNumber)(record["controls"]), text: (decodeString)(record["text"]), notice: (decodeString)(record["notice"]) } })
        await Bun.write(new URL(`../../../.cache/tmp/phone-settings-${process.env.PHONE_CAPTURE_PHASE ?? "after"}-office-${width}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
        reports.push({ width, ...state })
      } finally { await page.close() }
    }
    for (const state of reports) {
      expect(state.section).toBe(true)
      expect(state.controls).toBeGreaterThan(0)
      expect(state.text).toContain("Workspace view")
    }
    expect(reports[0]?.notice).toContain("simplified Office floor")
    expect(reports[0]?.notice).toContain("detailed interactive map is available on wider screens")
    for (const state of reports.slice(1)) expect(state.notice).toBe("")
  }, 30_000)

  test("notification headers stay on one line with toggles centered below both channel labels", async () => {
    for (const width of [390, 1440] as const) {
      const page = await fixture(`scenario=autonomy-goal-notification-settings-${width}#settings/notice`, width, "Machine offline")
      try {
        await page.evaluate(`document.querySelector('.preferences__more summary')?.click()`)
        await Bun.sleep(100)
        await page.evaluate(`document.querySelector('.notification-table')?.scrollIntoView({ block: 'center' })`)
        const layout = await page.evaluate(`(() => {
          const table = document.querySelector('.notification-table'), heads = [...table.querySelectorAll('thead th')], row = table.querySelector('tbody tr');
          return { names: heads.map(head => head.textContent.trim()), categories: [...table.querySelectorAll('tbody th > span:first-child')].map(cell => cell.textContent.trim()), details: [...table.querySelectorAll('tbody th .field__hint')].map(cell => cell.textContent.trim()),
            lines: heads.map(head => { const range = document.createRange(); range.selectNodeContents(head); return range.getClientRects().length }),
            offsets: [...row.querySelectorAll('td')].map((cell, index) => Math.abs((cell.querySelector('.switch').getBoundingClientRect().left + cell.querySelector('.switch').getBoundingClientRect().right) / 2 - (heads[index + 1].getBoundingClientRect().left + heads[index + 1].getBoundingClientRect().right) / 2)),
            overflow: document.documentElement.scrollWidth > innerWidth }; })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, names: (decodeArray(decodeString))(record["names"]), categories: (decodeArray(decodeString))(record["categories"]), details: (decodeArray(decodeString))(record["details"]), lines: (decodeArray(decodeNumber))(record["lines"]), offsets: (decodeArray(decodeNumber))(record["offsets"]), overflow: (decodeBoolean)(record["overflow"]) } })
        expect(layout.names).toEqual(["Event", "In app", "System"])
        expect(layout.categories).toEqual(["Work finished", "Needs your attention", "Machine offline", "Quota pace"])
        expect(layout.details).toEqual([
          "Get notified when a Session and everything it started, including subagents, shells and goals, has finished. Useful for long-running work.",
          "Get notified when a Session needs your decision, a guardrail blocks an action, or a run fails.",
          "Get notified when a paired machine stops reporting.",
          "Get notified when a provider quota is almost out or on pace to run out before it resets.",
        ])
        expect(layout.lines, JSON.stringify(layout)).toEqual([1, 1, 1])
        expect(layout.offsets.every((offset) => offset <= 1), JSON.stringify(layout)).toBe(true)
        expect(layout.overflow).toBe(false)
      } finally { await page.close() }
    }
  }, 20_000)

  test("keeps Autonomous and goal controls out of Settings at desktop and phone widths", async () => {
    for (const width of [1440, 390] as const) {
      const page = await fixture(`scenario=autonomy-goal-notification-settings-${width}`, width, "Appearance")
      try {
        expect(await page.evaluate(`document.querySelector('#autonomy-settings, .autonomy-choices, input[aria-label="Goal"]') === null`)).toBe(true)
        expect(await page.evaluate(`(document.querySelector('.page-head__support')?.textContent ?? '').includes('autonomy') === false`)).toBe(true)
      } finally { await page.close() }
    }
  }, 30_000)

  test("offers System alert permission only while undecided and shows the settled browser state", async () => {
    for (const permission of ["default", "granted", "denied"] as const) {
      const page = await browser!.openPage()
      try {
        await page.injectOnNewDocument(`Object.defineProperty(window, 'Notification', { configurable: true, value: class {
          static permission = ${JSON.stringify(permission)};
          static async requestPermission() { this.permission = 'granted'; return this.permission; }
        } })`)
        await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?scenario=autonomy-goal-notification-settings-390#settings/notice`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`(document.querySelector('.preferences__more summary')?.click(), document.querySelector('#notification-settings') !== null)`); attempt += 1) await Bun.sleep(50)
        const row = `(() => { const node = [...document.querySelectorAll('.preferences__row')].find(item => item.querySelector('strong')?.textContent === 'System alerts'), control = node?.querySelector('[role="switch"]');
          return { on: control?.getAttribute('aria-checked') === 'true', disabled: control?.disabled === true, status: node?.querySelector('small')?.textContent?.trim() ?? '' }; })()`
        expect(await page.evaluate(row)).toEqual({
          on: permission === "granted",
          disabled: permission === "denied",
          status: permission === "granted" ? "System alerts are allowed in this browser." : permission === "denied"
            ? "System alerts are blocked in this browser's site settings." : "System alerts are not requested yet.",
        })
        if (permission === "default") {
          await page.evaluate(`[...document.querySelectorAll('.preferences__row')].find(item => item.querySelector('strong')?.textContent === 'System alerts').querySelector('[role="switch"]').click()`)
          await Bun.sleep(300)
          expect(await page.evaluate(row)).toEqual({ on: true, disabled: false, status: "System alerts are allowed in this browser." })
        }
      } finally { await page.close() }
    }
  }, 30_000)

  test("renders Dark, Light and System Appearance illustrations in both themes at every viewport", async () => {
    for (const [width, height] of [[1440, 900], [820, 1180], [390, 844]] as const) for (const theme of ["light", "dark"] as const) {
      const page = await fixture(`scenario=autonomy-goal-notification-settings-${width === 820 ? 768 : width}`, width, "Appearance", theme, height)
      try {
        const cards = await page.evaluate(`(async () => {
          const buttons = [...document.querySelectorAll('.appearance-segments [role="radio"]')];
          return Promise.all(buttons.map(async button => {
            const art = button.querySelector('img');
            await art.decode();
            const box = art.getBoundingClientRect();
            return [button.textContent.trim(), art.naturalWidth, art.naturalHeight, box.width >= 44 && box.height >= 44];
          }));
        })()`)
        expect(cards, JSON.stringify({ width, theme })).toEqual([["Dark", 792, 450, true], ["Light", 792, 450, true], ["System", 792, 450, true]])
        await page.evaluate(`document.querySelector('.appearance-segments')?.scrollIntoView({ block: 'center' })`)
        await Bun.write(new URL(`../../../.cache/tmp/shell-settings-appearance-${width}x${height}-${theme}.png`, import.meta.url), Buffer.from(await page.screenshot(), "base64"))
      } finally { await page.close() }
    }
  }, 30_000)

  test("confirms one or all revoked-device removals without affecting enrolled machines", async () => {
    for (const [width, height] of [[1440, 900], [820, 1180], [390, 844]] as const) {
      const page = await fixture(`scenario=devices-enrollment-${width === 820 ? 768 : width}&deviceCleanup=two`, width, "Legacy-MacBook", undefined, height)
      try {
        const removeOne = 'button[aria-label="Remove Legacy-MacBook"]'
        expect(await page.evaluate(`document.querySelector(${JSON.stringify(removeOne)}) !== null && document.querySelector('button[aria-label="Remove all revoked devices"]') !== null`)).toBe(true)
        await page.evaluate(`document.querySelector(${JSON.stringify(removeOne)})?.click()`)
        expect(await page.evaluate(`document.querySelector('dialog[aria-label="Remove revoked device"]')?.open === true`)).toBe(true)
        expect(await page.evaluate(`document.querySelector('dialog[aria-label="Remove revoked device"]')?.contains(document.activeElement) === true`)).toBe(true)
        expect(await page.evaluate(`window.remoteCleanupReport().length`)).toBe(0)
        if (width === 1440) {
          const geometry = await page.evaluate(`(() => {
            const dialog=document.querySelector('dialog[aria-label="Remove revoked device"]'),head=dialog.querySelector('.overlay__head'),body=dialog.querySelector('.overlay__body'),title=head.querySelector('.overlay__title'),text=body.querySelector('p'),actions=body.querySelector('.device-cleanup-actions');
            const headBox=head.getBoundingClientRect(),titleBox=title.getBoundingClientRect(),bodyBox=body.getBoundingClientRect(),textBox=text.getBoundingClientRect(),actionsBox=actions.getBoundingClientRect(),headStyle=getComputedStyle(head),bodyStyle=getComputedStyle(body);
            const left=parseFloat(bodyStyle.paddingLeft),right=parseFloat(bodyStyle.paddingRight),bottom=parseFloat(bodyStyle.paddingBottom);
            return {sameInset:Math.abs(titleBox.left-headBox.left-parseFloat(headStyle.paddingLeft))<1&&Math.abs(left-parseFloat(headStyle.paddingLeft))<1&&Math.abs(textBox.left-bodyBox.left-left)<1,actionsInside:actionsBox.right<=bodyBox.right-right+1&&actionsBox.bottom<=bodyBox.bottom-bottom+1};
          })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, sameInset: (decodeBoolean)(record["sameInset"]), actionsInside: (decodeBoolean)(record["actionsInside"]) } })
          expect(geometry.sameInset).toBe(true)
          expect(geometry.actionsInside).toBe(true)
        }
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label') ?? ''`)).toBe("Remove Legacy-MacBook")
        expect(await page.evaluate(`document.querySelector('.device-table .device__name')?.textContent?.includes('Studio Mac') ?? false`)).toBe(true)
        await page.evaluate(`document.querySelector(${JSON.stringify(removeOne)})?.click()`)
        await page.evaluate(`document.querySelector('dialog[aria-label="Remove revoked device"] button[data-confirm-remove]')?.click()`)
        for (let attempt = 0; attempt < 40 && await page.evaluate(`document.body.innerText.includes('Legacy-MacBook')`, decodeBoolean); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`[...document.querySelectorAll('.device-table .device__name')].map(row => row.textContent.trim())`)).toEqual(["Studio Mac", "Workstation-Box", "Backup Mac"])
        for (let attempt = 0; attempt < 120 && await page.evaluate(`document.querySelector('button[aria-label="Remove all revoked devices"]')?.disabled !== false`, decodeBoolean); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`document.querySelector('button[aria-label="Remove all revoked devices"]')?.disabled === false`)).toBe(true)
        await page.evaluate(`document.querySelector('button[aria-label="Remove all revoked devices"]')?.click()`)
        for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog[aria-label="Remove all revoked devices"]')?.open === true`); attempt += 1) await Bun.sleep(25)
        expect(await page.evaluate(`document.querySelector('dialog[aria-label="Remove all revoked devices"]')?.open === true`)).toBe(true)
        await page.evaluate(`document.querySelector('dialog[aria-label="Remove all revoked devices"] button[data-confirm-remove]')?.click()`)
        for (let attempt = 0; attempt < 120 && await page.evaluate(`document.body.innerText.includes('Backup Mac')`, decodeBoolean); attempt += 1) await Bun.sleep(50)
        expect(await page.evaluate(`[...document.querySelectorAll('.device-table .device__name')].map(row => row.textContent.trim())`)).toEqual(["Studio Mac", "Workstation-Box"])
        expect(await page.evaluate(`window.remoteCleanupReport()`)).toEqual(["dev_legacy", "all"])
        expect(await page.evaluate(`document.activeElement?.textContent?.trim() ?? ''`)).toBe("Replace enrollment code")
      } finally { await page.close() }
    }
  }, 30_000)

  test("keeps a failed revoked-device removal visible until the user retries it", async () => {
    const page = await fixture("scenario=devices-enrollment-390&deviceCleanupFailure=once", 390, "Legacy-MacBook")
    try {
      await page.evaluate(`document.querySelector('button[aria-label="Remove Legacy-MacBook"]')?.click()`)
      await page.evaluate(`document.querySelector('dialog[aria-label="Remove revoked device"] button[data-confirm-remove]')?.click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('[role="alert"]')?.textContent?.includes('Device cleanup is unavailable') ?? false`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.querySelector('dialog[aria-label="Remove revoked device"] [role="alert"]')?.textContent?.includes('Device cleanup is unavailable') ?? false`)).toBe(true)
      expect(await page.evaluate(`document.body.innerText.includes('Legacy-MacBook')`)).toBe(true)
      expect(await page.evaluate(`window.remoteCleanupReport()`)).toEqual(["dev_legacy"])
      await page.evaluate(`document.querySelector('dialog[aria-label="Remove revoked device"] button[data-confirm-remove]')?.click()`)
      for (let attempt = 0; attempt < 40 && await page.evaluate(`document.body.innerText.includes('Legacy-MacBook')`, decodeBoolean); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.body.innerText.includes('Legacy-MacBook')`)).toBe(false)
      expect(await page.evaluate(`window.remoteCleanupReport()`)).toEqual(["dev_legacy", "dev_legacy"])
    } finally { await page.close() }
  }, 30_000)

  test("spaces device removal copy and actions while Cancel retains keyboard clearance", async () => {
    const observations = []
    for (const [width, height] of [[1440, 900], [390, 844]] as const) for (const theme of ["light", "dark"] as const) {
      const page = await fixture("view=settings&deviceCleanup=two#settings/account", width, "Remove all revoked devices", theme, height)
      try {
        await page.setCoarsePointer(width === 390)
        await page.setReducedMotion(true)
        const trigger = `document.querySelector('button[aria-label="Remove all revoked devices"]')`
        await page.evaluate(`${trigger}.focus()`)
        await page.pressKey("Enter", "Enter", 13, "\r")
        await page.pressKey("Tab", "Tab", 9)
        const geometry = await page.evaluate(`(() => {
          const dialog = document.querySelector('dialog[open][aria-label="Remove all revoked devices"]');
          const body = dialog.querySelector('.overlay__body');
          const surface = dialog.querySelector('.overlay__surface');
          const actions = body.querySelector('.device-cleanup-actions');
          const copy = body.querySelector('p');
          const cancel = actions.querySelector('button');
          const rect = node => node.getBoundingClientRect();
          const focus = getComputedStyle(cancel);
          const ring = parseFloat(focus.outlineWidth) + parseFloat(focus.outlineOffset);
          return {
            gap: rect(actions).top - rect(copy).bottom,
            bottom: rect(surface).bottom - rect(actions).bottom,
            focusClearance: rect(surface).bottom - rect(cancel).bottom - ring,
            cancelFocused: document.activeElement === cancel && cancel.textContent === 'Cancel' && cancel.matches(':focus-visible'),
            controlsFit: body.scrollWidth === body.clientWidth && [...actions.children].every(button => rect(button).height >= 44 && rect(button).right <= rect(body).right),
          };
        })()`)
        await page.pressEscape()
        const dismissed = await page.evaluate(`!document.querySelector('dialog[open]') && document.activeElement === ${trigger} && window.remoteCleanupReport().length === 0`)
        observations.push({ width, theme, geometry, dismissed })
      } finally { await page.close() }
    }
    expect(observations).toEqual(([1440, 390] as const).flatMap(width => (["light", "dark"] as const).map(theme => ({
      width, theme, geometry: { gap: 16, bottom: 16, focusClearance: 12, cancelFocused: true, controlsFit: true }, dismissed: true,
    }))))
  }, 30_000)

  test("returns device-removal focus to the clicked control without a focused click", async () => {
    const page = await fixture("scenario=devices-enrollment-390&deviceCleanup=two", 390, "Legacy-MacBook")
    try {
      for (const label of ["Remove Legacy-MacBook", "Remove all revoked devices"] as const) {
        await page.evaluate(`(() => {
          const trigger = document.querySelector('button[aria-label="${label}"]');
          document.querySelector('.skip-link').focus();
          const focus = trigger.focus;
          trigger.focus = () => {};
          trigger.click();
          trigger.focus = focus;
        })()`)
        expect(await page.evaluate(`document.querySelector('dialog[open]')?.getAttribute('aria-label') === ${JSON.stringify(label === "Remove Legacy-MacBook" ? "Remove revoked device" : "Remove all revoked devices")}`)).toBe(true)
        await page.pressEscape()
        expect(await page.evaluate(`document.activeElement?.getAttribute('aria-label') === ${JSON.stringify(label)}`)).toBe(true)
      }
    } finally { await page.close() }
  }, 15_000)

  test("returns focus to the remote Sessions opener after an unfocused click", async () => {
    for (const [width, trigger, label] of [[390, ".top-bar__switcher", "Sessions"]] as const) {
      const page = await scenario("conversation-workspace", width, "Studio Mac")
      try {
        await page.evaluate(`document.querySelector('.skip-link')?.focus(); document.querySelector(${JSON.stringify(trigger)})?.click()`)
        expect(await page.evaluate(`document.querySelector('dialog[aria-label="${label}"][open]') !== null`)).toBe(true)
        await page.pressEscape()
        const state = await page.evaluate(`({ open: document.querySelector('dialog[aria-label="${label}"][open]') !== null, focused: document.activeElement === document.querySelector(${JSON.stringify(trigger)}), active: document.activeElement?.outerHTML.slice(0, 120) ?? '' })`)
        expect(state, `${label}: ${JSON.stringify(state)}`).toMatchObject({ open: false, focused: true })
      } finally { await page.close() }
    }
  }, 15_000)

  test("exposes one remote main landmark and the active narrow navigation destination", async () => {
    const page = await scenario("conversation-workspace", 390, "Token expiry refactor")
    try {
      expect(await page.evaluate(`({
        main: document.querySelectorAll('main').length,
        skip: document.querySelector('.skip-link')?.getAttribute('href') ?? null,
      })`)).toEqual({ main: 1, skip: "#remote-main" })
      await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
      for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open]') !== null`); attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`[...document.querySelectorAll('dialog.overlay--sessions-sheet[open] .destinations [aria-current="page"]')].map(item => item.dataset.destination)`)).toEqual(["chat"])
      await page.pressEscape()
      for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open]') !== null`); attempt += 1) await Bun.sleep(50)
      await page.pressEscape()
      expect(await page.evaluate(`document.querySelector('.custom-select__dialog')?.hasAttribute('open') ?? false`)).toBe(false)
      await page.evaluate(`document.querySelector('.skip-link')?.focus()`)
      await page.pressKey("Enter", "Enter", 13)
      for (let attempt = 0; attempt < 20 && await page.evaluate(`document.activeElement?.id ?? ''`) !== "remote-main"; attempt += 1) await Bun.sleep(50)
      expect(await page.evaluate(`document.activeElement?.id ?? ''`)).toBe("remote-main")
    } finally {
      await page.close()
    }
  }, 30_000)

  test("moves through theme radios with one Tab stop", async () => {
    const page = await scenario("autonomy-goal-notification-settings", 390, "Appearance")
    try {
      await page.evaluate(`document.querySelector('.appearance-segments [role="radio"]')?.click()`)
      const group = (selector: string) => `(() => {
        const radios = [...document.querySelectorAll(${JSON.stringify(selector)})];
        return { checked: radios.findIndex(radio => radio.getAttribute('aria-checked') === 'true'),
          tabs: radios.map(radio => radio.tabIndex), focus: radios.indexOf(document.activeElement) };
      })()`
      const radioState = (selector: string) => page.evaluate(group(selector), (value: unknown) => { const record = decodeRecord(value); return { ...record, checked: (decodeNumber)(record["checked"]), tabs: (decodeArray(decodeNumber))(record["tabs"]), focus: (decodeNumber)(record["focus"]) } })
      expect(await radioState('.appearance-segments [role="radio"]')).toMatchObject({ checked: 0, tabs: [0, -1, -1] })
      await page.evaluate(`document.querySelector('.appearance-segments [role="radio"]')?.focus()`)
      await page.pressKey("ArrowRight", "ArrowRight", 39)
      expect(await radioState('.appearance-segments [role="radio"]')).toEqual({ checked: 1, tabs: [-1, 0, -1], focus: 1 })
      await page.pressKey("End", "End", 35)
      expect(await radioState('.appearance-segments [role="radio"]')).toEqual({ checked: 2, tabs: [-1, -1, 0], focus: 2 })

    } finally {
      await page.close()
    }
  }, 30_000)

  test("matches conversation workspace behavior across desktop, tablet, and mobile without an Activity screen or opener", async () => {
    for (const width of [1440, 768, 390] as const) {
      for (const theme of ["dark", "light"] as const) {
        const page = await scenario("conversation-workspace", width, "Studio Mac", theme)
        const state = await page.evaluate(`(() => {
          const visible = (element) => element instanceof HTMLElement && element.getBoundingClientRect().width > 0 && element.getBoundingClientRect().height > 0 && getComputedStyle(element).display !== 'none';
          const app = document.querySelector('.app');
          return {
            columns: app instanceof HTMLElement ? getComputedStyle(app).gridTemplateColumns.split(' ').filter(Boolean).length : 0,
            railPresent: document.querySelector('.workspace__rail') !== null,
            activityBarPresent: document.querySelector('.activity-bar') !== null,
            switcherVisible: visible(document.querySelector('.top-bar__switcher')),
            activityControl: document.querySelectorAll('button[aria-label="Open activity"]').length,
            activityNavigation: document.querySelectorAll('a[href="/remote/activity"]').length,
            bottomNavigationPresent: document.querySelector('.bottom-nav') !== null,
          };
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, columns: (decodeNumber)(record["columns"]), railPresent: (decodeBoolean)(record["railPresent"]), activityBarPresent: (decodeBoolean)(record["activityBarPresent"]), switcherVisible: (decodeBoolean)(record["switcherVisible"]), activityControl: (decodeNumber)(record["activityControl"]), activityNavigation: (decodeNumber)(record["activityNavigation"]), bottomNavigationPresent: (decodeBoolean)(record["bottomNavigationPresent"]) } })
        expect(state.columns).toBe(1)
        expect(state.railPresent).toBe(false)
        expect(state.activityBarPresent).toBe(false)
        expect(state.switcherVisible).toBe(true)
        expect(state.activityControl).toBe(0)
        expect(state.activityNavigation).toBe(0)
        expect(state.bottomNavigationPresent).toBe(false)
        await page.close()
      }
    }
  }, 30_000)

  test("does not apply the centered conversation-empty composition to Sessions or Settings", async () => {
    for (const [view, expected] of [
      ["sessions", "No Sessions yet"],
      ["settings", "Account"],
    ] as const) {
      const page = await fixture(`view=${view}&sessions=empty`, 768, expected)
      const state = await page.evaluate(`(() => {
        const app = document.querySelector('.app');
        const scroll = document.querySelector('.workspace__scroll');
        return {
          classes: app?.className ?? '',
          placeItems: scroll instanceof HTMLElement ? getComputedStyle(scroll).placeItems : '',
        };
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, classes: (decodeString)(record["classes"]), placeItems: (decodeString)(record["placeItems"]) } })
      expect(state.classes).toContain(`app--${view}`)
      expect(state.classes).not.toContain("app--empty")
      expect(state.placeItems).not.toContain("center")
      await page.close()
    }
  }, 30_000)

  test("keeps the Sessions sheet rows compact while switching repository context", async () => {
    const page = await scenario("conversation-workspace", 1440, "auth_guard.go")
    for (const [project, title] of [["auth", "Token expiry refactor"], ["indexer", "Query batch indexer"], ["mesh", "Mesh peer sync daemon"]] as const) {
      await selectSessionWorkspace(page, project, title, ".overlay--sessions-sheet", ".session-row")
      const rows = await page.evaluate(`[...document.querySelectorAll('.overlay--sessions-sheet .session-row')].map(row=>({height:row.getBoundingClientRect().height,text:row.textContent.replace(/\\s+/g,' ').trim()}))`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), text: (decodeString)(record["text"]) } }))
      expect(rows).toHaveLength(1)
      expect(rows[0]?.height).toBeLessThanOrEqual(96)
      expect(rows[0]?.text).toContain(title)
      expect(rows[0]?.text).not.toContain("openai/gpt-6")
      await page.pressEscape()
      for (let attempt = 0; attempt < 40 && await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open]') !== null`); attempt += 1) await Bun.sleep(50)
    }
    await page.close()
  }, 30_000)

  test("uses the compact Sessions composition with one page heading and a generic New session action", async () => {
    const page = await scenario("session-list", 768, "Async Auth Token Revocation Migration")
    await selectSessionWorkspace(page, "db-pruner", "Postgres Partition Pruning Worker")
    const state = await page.evaluate(`(() => { const heading=document.querySelector('.sessions-page .page-head'); const grid=document.querySelector('.sessions-table'); const action=document.querySelector('.sessions-page > .page-head .new-session__trigger'); return {headingVisible:heading instanceof HTMLElement&&getComputedStyle(heading).display!=='none',title:document.querySelectorAll('.sessions-page h1').length===1?document.querySelector('.sessions-page h1').textContent.trim():'',newSession:action instanceof HTMLElement&&action.getBoundingClientRect().height>0,columns:grid instanceof HTMLElement?getComputedStyle(grid).gridTemplateColumns.split(' ').length:0} })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, headingVisible: (decodeBoolean)(record["headingVisible"]), title: (decodeString)(record["title"]), newSession: (decodeBoolean)(record["newSession"]), columns: (decodeNumber)(record["columns"]) } })
    expect(state.headingVisible).toBe(true)
    expect(state.title).toBe("Session library")
    expect(state.newSession).toBe(true)
    expect(state.columns).toBe(1)
    await page.close()
  }, 30_000)

  test("uses available desktop width for the session list without losing rows or targets", async () => {
    const page = await scenario("session-list", 1440, "Async Auth Token Revocation Migration")
    await selectSessionWorkspace(page, "db-pruner", "Postgres Partition Pruning Worker")
    for (const width of [1280, 1440, 1599, 1600, 2048, 2560] as const) {
      await page.setViewport(width, 900)
      const state = await page.evaluate(`(() => {
        const table = document.querySelector('.sessions-results')
        const rows = [...document.querySelectorAll('.sessions-table__row')]
        const targets = [...document.querySelectorAll('.sessions-table__select')]
        const body = document.querySelector('.suite-page--wide > .preferences__body')
        if (!(table instanceof HTMLElement) || !(rows[0] instanceof HTMLElement) || targets.length === 0 || !(body instanceof HTMLElement)) throw new Error('session list Sessions table missing')
        const layout = document.querySelector('.sessions-page__layout').getBoundingClientRect()
        const bodyRect = body.getBoundingClientRect()
        const bodyStyle = getComputedStyle(body)
        const padStart = parseFloat(bodyStyle.paddingInlineStart)
        const padEnd = parseFloat(bodyStyle.paddingInlineEnd)
        const available = body.clientWidth
        const expectedWidth = Math.min(available - padStart - padEnd, 945)
        const centering = (available - padStart - padEnd - expectedWidth) / 2
        return {
          available,
          expectedWidth,
          expectedStartGap: padStart + centering,
          expectedEndGap: padEnd + centering,
          width: layout.width,
          startGap: layout.left - (bodyRect.left + body.clientLeft),
          endGap: bodyRect.left + body.clientLeft + available - layout.right,
          gutter: padStart,
          headerEndGap: document.querySelector('.top-bar').getBoundingClientRect().right - Math.max(...[...document.querySelectorAll('.top-bar__end button')].filter(button => button.getClientRects().length).map(button => button.getBoundingClientRect().right)),
          tableWidth: table.getBoundingClientRect().width,
          contentWidth: document.querySelector('.sessions-page__content').getBoundingClientRect().width,
          viewport: innerWidth,
          rows: rows.length,
          columns: getComputedStyle(rows[0]).gridTemplateColumns.split(' ').length,
          minTargetHeight: Math.min(...targets.map(target => target.getBoundingClientRect().height)),
          overflowing: document.documentElement.scrollWidth > innerWidth,
        }
      })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, available: (decodeNumber)(record["available"]), expectedWidth: (decodeNumber)(record["expectedWidth"]), expectedStartGap: (decodeNumber)(record["expectedStartGap"]), expectedEndGap: (decodeNumber)(record["expectedEndGap"]), width: (decodeNumber)(record["width"]), startGap: (decodeNumber)(record["startGap"]), endGap: (decodeNumber)(record["endGap"]), gutter: (decodeNumber)(record["gutter"]), headerEndGap: (decodeNumber)(record["headerEndGap"]), viewport: (decodeNumber)(record["viewport"]), rows: (decodeNumber)(record["rows"]), columns: (decodeNumber)(record["columns"]), minTargetHeight: (decodeNumber)(record["minTargetHeight"]), overflowing: (decodeBoolean)(record["overflowing"]), tableWidth: (decodeNumber)(record["tableWidth"]), contentWidth: (decodeNumber)(record["contentWidth"]) } })
      expect(Math.abs(state.width - state.expectedWidth), JSON.stringify(state)).toBeLessThanOrEqual(1)
      expect(Math.abs(state.startGap - state.expectedStartGap), JSON.stringify(state)).toBeLessThanOrEqual(1)
      expect(Math.abs(state.endGap - state.expectedEndGap), JSON.stringify(state)).toBeLessThanOrEqual(1)
      expect(state.headerEndGap, JSON.stringify(state)).toBeGreaterThanOrEqual(0)
      expect(state.tableWidth).toBeGreaterThanOrEqual(state.contentWidth - 2)
      expect(state.rows).toBe(1)
      expect(state.columns).toBe(4)
      expect(state.minTargetHeight).toBeGreaterThanOrEqual(44)
      expect(state.overflowing).toBe(false)
    }
    await page.close()
  }, 30_000)

  test("keeps every Sessions selection target touch-sized on compact layouts", async () => {
    for (const width of [390, 768] as const) {
      for (const theme of ["light", "dark"] as const) {
        const page = await scenario("session-list", width, "Async Auth Token Revocation Migration", theme)
        const targets: { readonly height: number; readonly width: number }[] = []
        for (const [directory, title] of [
          ["auth-gate", "Async Auth Token Revocation Migration"],
          ["telemetry-daemon", "Telemetry Event Buffer Flush Daemon"],
          ["cache-redis", "Redis Cache Cluster Rebalancing Spec"],
          ["db-pruner", "Postgres Partition Pruning Worker"],
        ] as const) {
          await selectSessionWorkspace(page, directory, title)
          targets.push(...await page.evaluate(`[...document.querySelectorAll('.sessions-table__select')].map(button => ({ height: button.getBoundingClientRect().height, width: button.getBoundingClientRect().width }))`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), width: (decodeNumber)(record["width"]) } })))
        }
        expect(targets).toHaveLength(4)
        expect(targets.every((target) => target.height >= 44 && target.width >= 44)).toBe(true)
        expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
        await page.close()
      }
    }
  }, 30_000)

  test("keeps session list compact Session status under its title and pin on the title row without losing metadata", async () => {
    for (const width of [390, 768] as const) {
      for (const theme of ["light", "dark"] as const) {
        const page = await scenario("session-list", width, "Async Auth Token Revocation Migration", theme)
        const state = await page.evaluate(`(() => {
          const row = document.querySelector('.sessions-table__row')
          const title = row?.querySelector('.sessions-table__title')
          const status = row?.querySelector('.sessions-table__status')
          if (!(row instanceof HTMLElement) || !(title instanceof HTMLElement) || !(status instanceof HTMLElement)) throw new Error('session list Session row missing')
          return {
            rowHeight: row.getBoundingClientRect().height,
            statusOffset: status.getBoundingClientRect().top - title.getBoundingClientRect().top,
            title: title.querySelector('.sessions-table__name')?.textContent?.trim() ?? '',
            openCueHidden: title.querySelector('.sessions-table__open-cue')?.getAttribute('aria-hidden') === 'true',
            project: document.querySelector('.sessions-page__title')?.textContent?.trim() ?? '',
            updated: row.querySelector('.sessions-table__updated')?.textContent?.trim() ?? '',
            targets: [...document.querySelectorAll('.sessions-table__select')].map(button => button.getBoundingClientRect().height),
            rowCount: document.querySelectorAll('.sessions-table__row').length,
            overflowing: document.documentElement.scrollWidth > innerWidth,
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, rowHeight: (decodeNumber)(record["rowHeight"]), statusOffset: (decodeNumber)(record["statusOffset"]), title: (decodeString)(record["title"]), openCueHidden: (decodeBoolean)(record["openCueHidden"]), project: (decodeString)(record["project"]), updated: (decodeString)(record["updated"]), targets: (decodeArray(decodeNumber))(record["targets"]), rowCount: (decodeNumber)(record["rowCount"]), overflowing: (decodeBoolean)(record["overflowing"]) } })
        expect(state.statusOffset).toBeGreaterThanOrEqual(44)
        expect(state.statusOffset).toBeLessThanOrEqual(72)
        expect(state.rowHeight).toBeLessThanOrEqual(width === 390 ? 164 : 150)
        expect(state.title).toBe("Async Auth Token Revocation Migration")
        expect(state.openCueHidden).toBe(true)
        expect(state.project).toBe("auth-gate")
        expect(state.updated).not.toBe("")
        expect(state.targets).toHaveLength(1)
        expect(state.targets.every((height) => height >= 44)).toBe(true)
        expect(state.rowCount).toBe(1)
        expect(await page.evaluate(`[...document.querySelectorAll('.workspace-select [aria-label="Workspace"]')].some(trigger => trigger.getBoundingClientRect().width > 0)`)).toBe(true)
        expect(state.overflowing).toBe(false)
        await page.close()
      }
    }
  }, 30_000)

  test("shows the selected idle Session's real state in the mobile conversation context", async () => {
    for (const theme of ["light", "dark"] as const) {
      const page = await scenario("conversation-workspace", 390, "Token expiry refactor", theme)
      const status = await page.evaluate(`(() => {
        const control = document.querySelector('.composer .session-status__autonomous-trigger');
        return { label: control?.textContent?.trim() ?? '', visible: control instanceof HTMLElement && control.getBoundingClientRect().height > 0 && getComputedStyle(control).display !== 'none' };
      })()`)
      expect(status).toEqual({ label: "Always Ask", visible: true })
      expect(await page.evaluate(`document.querySelector('.top-bar__title') !== null && document.querySelector('.top-bar__title').textContent.includes('Running') === false`)).toBe(true)
      expect(await page.evaluate(`document.documentElement.scrollWidth <= innerWidth`)).toBe(true)
      await page.close()
    }
  }, 30_000)

  test("aligns conversation decision cards with the transcript in one start-aligned column", async () => {
    const page = await scenario("permission-guardrail-form-requests", 1440, "Permission · Write File Request · 1 of 6")
    const layout = await page.evaluate(`(() => {
      const transcript = document.querySelector('.transcript')
      const requests = document.querySelector('#pending-requests')
      if (!(transcript instanceof HTMLElement) || !(requests instanceof HTMLElement)) throw new Error('Conversation transcript or pending decisions missing')
      const bounds = transcript.getBoundingClientRect()
      return {
        transcript: { left: bounds.left, right: bounds.right },
        cards: [...requests.querySelectorAll('.request')].map(card => { const rect = card.getBoundingClientRect(); return { left: rect.left, right: rect.right } }),
        requestsFollowTranscript: Boolean(transcript.compareDocumentPosition(requests) & Node.DOCUMENT_POSITION_FOLLOWING),
      }
    })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, transcript: ((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]) } })(record["transcript"]), cards: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, left: (decodeNumber)(record["left"]), right: (decodeNumber)(record["right"]) } }))(record["cards"]), requestsFollowTranscript: (decodeBoolean)(record["requestsFollowTranscript"]) } })
    expect(layout.cards).toHaveLength(1)
    expect(layout.cards.every((card) => Math.abs(card.left - layout.transcript.left) <= 1 && Math.abs(card.right - layout.transcript.right) <= 1)).toBe(true)
    expect(layout.requestsFollowTranscript).toBe(true)
    await page.close()
  }, 30_000)

  test("marks selected question options with an inset accent bar without losing native answers or touch targets", async () => {
    for (const [width, initialMarker, settleCount, optionCount] of [
      [390, "Permission · Network Socket Access · 1 of 3", 2, 2],
      [768, "Guardrail · destructive-git · 1 of 2", 1, 3],
      [1440, "Permission · Write File Request · 1 of 6", 3, 2],
    ] as const) {
      for (const theme of ["light", "dark"] as const) {
        const page = await scenario("permission-guardrail-form-requests", width, initialMarker, theme)
        for (let step = 0; step < settleCount; step += 1) {
          const selector = step === 0 && width !== 768 ? ".request--permission" : ".request--guardrail"
          const ready = `document.querySelectorAll('#pending-requests .request').length === 1 && document.querySelector('#pending-requests .collapsible[data-open] ${selector} .request__actions button:enabled') !== null`
          for (let attempt = 0; attempt < 60 && !await page.evaluate(ready); attempt++) await Bun.sleep(25)
          expect(await page.evaluate(ready), `${width} step ${step}`).toBe(true)
          await page.evaluate(`[...document.querySelectorAll('#pending-requests .collapsible[data-open] ${selector} .request__actions button:enabled')].find(button => button.textContent.trim() === 'Allow once').click()`)
        }
        for (let attempt = 0; attempt < 60 && !await page.evaluate(`document.querySelector('#pending-requests .collapsible[data-open] form .question__option') !== null`); attempt++) await Bun.sleep(25)
        expect(await page.evaluate(`window.remoteMutationReport().map(item => item.operation)`)).toEqual([
          ...(width === 768 ? [] : ["session.permission.reply"]),
          "session.guardrail.request.reply",
          ...(width === 1440 ? ["session.guardrail.request.reply"] : []),
        ])
        const state = await page.evaluate(`(() => {
          const options = [...document.querySelectorAll('#pending-requests .collapsible[data-open] .question__option')]
          const selected = options.find(option => option.querySelector('input:checked'))
          const other = options.find(option => option.querySelector('input:not(:checked)'))
          if (!(selected instanceof HTMLElement) || !(other instanceof HTMLElement)) throw new Error(JSON.stringify({ width: innerWidth, header: document.querySelector('#pending-requests .request__header')?.textContent, actions: [...document.querySelectorAll('#pending-requests button')].map(b => b.textContent), options: options.length, checked: !!selected, sent: window.remoteMutationReport().map(item => item.operation) }))
          const probe = document.createElement('i')
          probe.style.color = 'var(--yc-accent-graphic)'
          selected.append(probe)
          const accent = getComputedStyle(probe).color
          probe.remove()
          return {
            selectedBar: getComputedStyle(selected).boxShadow === accent + ' 2px 0px 0px 0px inset',
            otherBar: getComputedStyle(other).boxShadow,
            options: options.length,
            minHeight: Math.min(...options.map(option => option.getBoundingClientRect().height)),
            selectedClipPath: getComputedStyle(selected.querySelector('input')).clipPath,
            otherClipPath: getComputedStyle(other.querySelector('input')).clipPath,
            selectedFill: getComputedStyle(selected).backgroundColor,
            otherFill: getComputedStyle(other).backgroundColor,
            checked: document.querySelectorAll('.request .question__option input:checked').length,
            actions: document.querySelectorAll('.request button').length,
            overflowing: document.documentElement.scrollWidth > innerWidth,
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, selectedBar: decodeBoolean(record["selectedBar"]), otherBar: decodeString(record["otherBar"]), options: (decodeNumber)(record["options"]), minHeight: (decodeNumber)(record["minHeight"]), selectedClipPath: (decodeString)(record["selectedClipPath"]), otherClipPath: (decodeString)(record["otherClipPath"]), selectedFill: (decodeString)(record["selectedFill"]), otherFill: (decodeString)(record["otherFill"]), checked: (decodeNumber)(record["checked"]), actions: (decodeNumber)(record["actions"]), overflowing: (decodeBoolean)(record["overflowing"]) } })
        expect(state.options).toBe(optionCount)
        expect(state.minHeight).toBeGreaterThanOrEqual(44)
        expect(state.selectedClipPath).toBe("inset(50%)")
        expect(state.otherClipPath).toBe("inset(50%)")
        expect(state.selectedBar).toBe(true)
        expect(state.otherBar).toBe("none")
        expect(state.selectedFill).toBe("rgba(0, 0, 0, 0)")
        expect(state.otherFill).toBe("rgba(0, 0, 0, 0)")
        expect(state.checked).toBeGreaterThan(0)
        expect(state.actions).toBeGreaterThanOrEqual(2)
        expect(state.overflowing).toBe(false)
        await page.close()
      }
    }
  }, 30_000)

  test("keeps compact decision and account actions at least 44px", async () => {
    const tablet = await scenario("permission-guardrail-form-requests", 768, "Guardrail · destructive-git · 1 of 2")
    const tabletHeights = await tablet.evaluate(`[...document.querySelectorAll('.requests button')].map(button=>button.getBoundingClientRect().height)`, decodeArray(decodeNumber))
    expect(tabletHeights.length).toBeGreaterThan(0)
    expect(tabletHeights.every((height) => height >= 44)).toBe(true)
    await tablet.close()

    const mobile = await scenario("signed-out", 390, "Continue with Google")
    expect(await mobile.evaluate(`document.querySelector('.sign-in__provider')?.getBoundingClientRect().height ?? 0`)).toBeGreaterThanOrEqual(44)
    await mobile.close()
  }, 30_000)

  test("signed-out routes center the sign-in panel beside access navigation and preserve both methods", async () => {
    for (const view of ["chat", "sessions", "settings"] as const) {
      const page = await fixture(`view=${view}&account=signedout`, 390, "Continue with Google")
      for (const width of [320, 390, 768, 1440] as const) {
        await page.setViewport(width, 844)
        const state = await page.evaluate(`(() => {
          const panel = document.querySelector('.sign-in__panel')
          if (!(panel instanceof HTMLElement)) throw new Error('sign-in panel missing')
          const content = document.querySelector('.sign-in__content')
          if (!(content instanceof HTMLElement)) throw new Error('Access navigation content is missing')
          const frame = content.getBoundingClientRect()
          const alternative = content.querySelector('.access-alternative')
          if (alternative) alternative.open = true
          const inner = panel.clientWidth - parseFloat(getComputedStyle(panel).paddingLeft) - parseFloat(getComputedStyle(panel).paddingRight)
          const box = panel.getBoundingClientRect()
          return {
            workspace: document.querySelector('.app') !== null,
            heading: document.querySelector('h1')?.textContent?.trim() ?? '',
            providers: [...content.querySelectorAll('.sign-in__provider')].map(button => ({ label: button.textContent.trim(), height: button.getBoundingClientRect().height, width: button.getBoundingClientRect().width })),
            panelWidth: inner,
            centered: Math.abs(box.left + box.width / 2 - frame.left - frame.width / 2) <= 2 && (innerWidth <= 760 || Math.abs(box.width - Math.min(475, frame.width - 2 * Math.min(100, Math.max(22, innerWidth * 0.051)))) < 2),
            overflowing: document.documentElement.scrollWidth > innerWidth,
          }
        })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, workspace: (decodeBoolean)(record["workspace"]), heading: (decodeString)(record["heading"]), providers: (decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, label: (decodeString)(record["label"]), height: (decodeNumber)(record["height"]), width: (decodeNumber)(record["width"]) } }))(record["providers"]), panelWidth: (decodeNumber)(record["panelWidth"]), centered: (decodeBoolean)(record["centered"]), overflowing: (decodeBoolean)(record["overflowing"]) } })
        expect(state.workspace).toBe(false)
        expect(state.heading).toBe("Sign in")
        expect(state.providers.map((provider) => provider.label)).toEqual(["Continue with Google", "Sign in"])
        expect(state.providers.every((provider) => provider.height >= 44 && provider.width >= 44 && provider.width <= state.panelWidth + 1)).toBe(true)
        expect(state.centered).toBe(true)
        expect(state.overflowing).toBe(false)
      }
      await page.close()
    }
  }, 60_000)

  test("keeps mobile device records compact with every reported field and action", async () => {
    const page = await scenario("devices-enrollment", 390, "Enrollment code (shown once)")
    for (const width of [320, 390, 430] as const) {
      await page.setViewport(width, 844)
      const rows = await page.evaluate(`[...document.querySelectorAll('.device-table .device')].map(row => {
        const name = row.querySelector('.device__name')
        const registration = row.querySelector('.device__registration')
        const connection = row.querySelector('.device__connection')
        const lastSeen = row.querySelector('.device__last-seen')
        const action = row.querySelector('.device__action button')
        if (!(name instanceof HTMLElement) || !(registration instanceof HTMLElement) || !(connection instanceof HTMLElement) || !(lastSeen instanceof HTMLElement)) throw new Error('device enrollment device field missing')
        const box = row.getBoundingClientRect()
        return {
          height: box.height,
          name: name.textContent.trim(),
          registration: registration.textContent.trim(),
          connection: connection.textContent.trim(),
          lastSeen: lastSeen.textContent.trim(),
          actionHeight: action?.getBoundingClientRect().height ?? 0,
          aligned: Math.abs(name.getBoundingClientRect().top - registration.getBoundingClientRect().top) <= 4 && Math.abs(connection.getBoundingClientRect().top - lastSeen.getBoundingClientRect().top) <= 4,
          contained: [name, registration, connection, lastSeen, action].filter(Boolean).every(element => element.getBoundingClientRect().left >= box.left && element.getBoundingClientRect().right <= box.right),
        }
      })`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, height: (decodeNumber)(record["height"]), name: (decodeString)(record["name"]), registration: (decodeString)(record["registration"]), connection: (decodeString)(record["connection"]), lastSeen: (decodeString)(record["lastSeen"]), actionHeight: (decodeNumber)(record["actionHeight"]), aligned: (decodeBoolean)(record["aligned"]), contained: (decodeBoolean)(record["contained"]) } }))
      expect(rows).toHaveLength(3)
      expect(rows.map((row) => row.name)).toEqual(["Studio Mac", "Workstation-Box", "Legacy-MacBook"])
      expect(rows.map((row) => row.registration)).toEqual(["Enrolled", "Enrolled", "Revoked"])
      expect(rows.map((row) => row.connection)).toEqual(["Online", "Offline", "Disconnected"])
      expect(rows.every((row) => row.lastSeen.length > 0 && row.aligned && row.contained)).toBe(true)
      expect(rows[0]!.height).toBeLessThanOrEqual(140)
      expect(rows[1]!.height).toBeLessThanOrEqual(140)
      expect(rows[2]!.height).toBeLessThanOrEqual(140)
      expect(rows[0]!.actionHeight).toBeGreaterThanOrEqual(44)
      expect(rows[1]!.actionHeight).toBeGreaterThanOrEqual(44)
      expect(rows[2]!.actionHeight).toBeGreaterThanOrEqual(44)
      expect(await page.evaluate(`document.documentElement.scrollWidth > innerWidth`)).toBe(false)
    }
    await page.close()
  }, 30_000)

  test("keeps loading, signed-out, offline, pending-decision, revoked-device, and selected-session states truthful", async () => {
    const pending = await fixture("view=settings&account=pending", 768, "Checking account")
    const pendingText = await pending.evaluate(`document.body.innerText`)
    expect(pendingText).not.toContain("Signed out")
    expect(pendingText).not.toContain("Continue with Google")
    await pending.close()

    const signedOut = await scenario("signed-out", 390, "Continue with Google")
    expect(await signedOut.evaluate(`document.querySelector('.app') === null && document.querySelector('main.sign-in') !== null`)).toBe(true)
    await signedOut.close()

    const offline = await scenario("selected-machine-offline", 768, "Studio Mac is not reachable")
    expect(await offline.evaluate(`document.querySelector('.remote-connection')?.getAttribute('aria-label') ?? ''`)).toContain("Studio Mac is not reachable")
    await offline.close()

    const devices = await scenario("devices-enrollment", 1440, "Enrollment code (shown once)")
    const deviceState = await devices.evaluate(`(() => {
      const rows=[...document.querySelectorAll('.device-table .device')];
      const revoked=rows.find(row=>row.textContent.includes('Legacy-MacBook'));
      return {
        account:document.querySelector('#account-settings')?.closest('section')?.innerText ?? '',
        revokedActions:revoked?.querySelectorAll('button').length ?? -1,
        selected:document.querySelector('.app')?.classList.contains('app--selected') ?? false,
      };
    })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, account: (decodeString)(record["account"]), revokedActions: (decodeNumber)(record["revokedActions"]), selected: (decodeBoolean)(record["selected"]) } })
    expect(deviceState.account).toContain("account_fixture")
    expect(deviceState.account).not.toContain("[account name]")
    expect(deviceState.revokedActions).toBe(1)
    expect(deviceState.selected).toBe(false)
    await devices.close()
  }, 30_000)

  test("keeps a delayed account check truthful through the signed-in transition", async () => {
    const page = await requireBrowser().openPage()
    try {
      await page.setViewport(390, 844)
      await page.injectOnNewDocument(`(() => {
        window.accountSamples = [];
        const read = () => ({
          status: document.querySelector('.remote-connection')?.getAttribute('aria-label') ?? '',
          account: document.querySelector('#account-settings')?.closest('section')?.textContent?.trim() ?? '',
          signIn: document.querySelector('main.sign-in') !== null,
        });
        new MutationObserver(() => {
          const next = read();
          if (JSON.stringify(window.accountSamples.at(-1)) !== JSON.stringify(next)) window.accountSamples.push(next);
        }).observe(document, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['aria-label'] });
      })()`)
      await page.navigate(url("/verify/remote.html?view=settings&accountDelay=900#settings/account"))
      for (let attempt = 0; attempt < 30 && !await page.evaluate(`document.querySelector('.remote-connection')?.getAttribute('aria-label')?.includes('Checking account') === true`); attempt += 1) await Bun.sleep(20)
      const read = () => page.evaluate(`({
        status: document.querySelector('.remote-connection')?.getAttribute('aria-label') ?? '',
        account: document.querySelector('#account-settings')?.closest('section')?.textContent?.trim() ?? '',
        signIn: document.querySelector('main.sign-in') !== null,
        overflow: document.documentElement.scrollWidth > innerWidth,
        screen: document.querySelectorAll('.workspace__main .loading-placeholder--screen[role="status"]').length,
      })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, status: (decodeString)(record["status"]), account: (decodeString)(record["account"]), signIn: (decodeBoolean)(record["signIn"]), overflow: (decodeBoolean)(record["overflow"]), screen: (decodeNumber)(record["screen"]) } })
      const pending = await read()
      expect(pending.status).toContain("Checking account")
      expect(pending.account).toContain("Checking account")
      expect(pending.screen).toBe(1)
      expect(await page.evaluate(`document.querySelector('button') !== null && [...document.querySelectorAll('button')].every(button => !button.textContent?.includes('Create enrollment code'))`)).toBe(true)
      expect(pending.signIn).toBe(false)
      await Bun.sleep(300)
      expect((await read()).status).toContain("Checking account")
      for (let attempt = 0; attempt < 40 && !(await read()).account.includes("user_fixture"); attempt++) await Bun.sleep(50)
      const settled = await read()
      expect(settled.status).toBe("Connected")
      expect(await page.evaluate(`document.querySelector('.remote-connection-label')?.textContent?.trim() ?? ''`)).toBe("Connected")
      expect(settled.account).toContain("user_fixture")
      expect(settled.screen).toBe(0)
      expect(settled.signIn).toBe(false)
      expect(settled.overflow).toBe(false)
      const samples = await page.evaluate(`window.accountSamples`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, status: (decodeString)(record["status"]), account: (decodeString)(record["account"]), signIn: (decodeBoolean)(record["signIn"]) } }))
      expect(samples.some((sample) => sample.status.includes("Checking account"))).toBe(true)
      expect(samples.some((sample) => sample.status === "Connected" && sample.account.includes("user_fixture"))).toBe(true)
      expect(samples.every((sample) => !sample.status.includes("Signed out") && !sample.account.includes("not signed in") && !sample.signIn)).toBe(true)
      expect(await page.evaluate(`window.remoteMutationReport().filter(request => request.operation === 'session.prompt').length`)).toBe(0)
    } finally {
      await page.close()
    }
  }, 30_000)

  test("resolves delayed account rejection and unavailable responses without an early sign-in screen", async () => {
    for (const [mode, expectedStatus, expectedAccount, expectedSignIn] of [
      ["signedout", "", "", true],
      ["unavailable", "Remote access is not available yet", "not enabled", false],
    ] as const) {
      const page = await requireBrowser().openPage()
      try {
        await page.setViewport(390, 844)
        await page.injectOnNewDocument(`(() => {
          window.accountSamples = [];
          const read = () => ({
            status: document.querySelector('.remote-connection')?.getAttribute('aria-label') ?? '',
            account: document.querySelector('#account-settings')?.closest('section')?.textContent?.trim() ?? '',
            signIn: document.querySelector('main.sign-in') !== null,
          });
          new MutationObserver(() => {
            const next = read();
            if (JSON.stringify(window.accountSamples.at(-1)) !== JSON.stringify(next)) window.accountSamples.push(next);
          }).observe(document, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['aria-label'] });
        })()`)
        await page.navigate(url(`/verify/remote.html?view=settings&account=${mode}&accountDelay=900#settings/account`))
        const read = () => page.evaluate(`({
          status: document.querySelector('.remote-connection')?.getAttribute('aria-label') ?? '',
          account: document.querySelector('#account-settings')?.closest('section')?.textContent?.trim() ?? '',
          signIn: document.querySelector('main.sign-in') !== null,
          overflow: document.documentElement.scrollWidth > innerWidth,
        })`, (value: unknown) => { const record = decodeRecord(value); return { ...record, status: (decodeString)(record["status"]), account: (decodeString)(record["account"]), signIn: (decodeBoolean)(record["signIn"]), overflow: (decodeBoolean)(record["overflow"]) } })
        expect(await read()).toMatchObject({ status: expect.stringContaining("Checking account"), signIn: false })
        await Bun.sleep(300)
        expect(await read()).toMatchObject({ status: expect.stringContaining("Checking account"), signIn: false })
        const settledNow = (state: { readonly status: string; readonly signIn: boolean }) => expectedSignIn ? state.signIn : state.status.includes(expectedStatus)
        for (let attempt = 0; attempt < 40 && !settledNow(await read()); attempt++) await Bun.sleep(50)
        const settled = await read()
        expect(settled.signIn).toBe(expectedSignIn)
        if (!expectedSignIn) {
          expect(settled.status).toContain(expectedStatus)
          expect(settled.account).toContain(expectedAccount)
        }
        expect(settled.overflow).toBe(false)
        const samples = await page.evaluate(`window.accountSamples`, decodeArray((value: unknown) => { const record = decodeRecord(value); return { ...record, status: (decodeString)(record["status"]), account: (decodeString)(record["account"]), signIn: (decodeBoolean)(record["signIn"]) } }))
        const boundary = samples.findIndex(settledNow)
        expect(boundary).toBeGreaterThan(0)
        expect(samples.slice(0, boundary).every((sample) => !sample.signIn && !sample.status.includes("Signed out"))).toBe(true)
        expect(samples.at(-1)?.signIn).toBe(expectedSignIn)
        if (mode === "unavailable") expect(samples.every((sample) => !sample.signIn)).toBe(true)
      } finally {
        await page.close()
      }
    }
  }, 30_000)

  test("renders truthful permission and guardrail actions without unsupported controls", async () => {
    const page = await scenario("permission-guardrail-form-requests", 1440, "Permission · Write File Request · 1 of 6")
    const permission = await page.evaluate(`[...document.querySelectorAll('.request--permission .request__actions button')].map(button => button.textContent.trim())`, decodeArray(decodeString))
    const unsupported = await page.evaluate(`['New Session','Retry','Permission Guardrail'].filter(label => document.body.innerText.includes(label))`, decodeArray(decodeString))
    expect(permission).toEqual(["Deny", "Allow once"])
    expect(permission).not.toContain("Allow for this Session")
    expect(unsupported).toEqual([])
    await page.evaluate(`[...document.querySelectorAll('.request--permission .request__actions button')].find(button => button.textContent.trim() === 'Allow once').click()`)
    for (let attempt = 0; attempt < 30 && !await page.evaluate(`document.querySelector('.request--guardrail .request__header')?.textContent?.includes('Guardrail · compiler-refactor · 1 of 5')`); attempt += 1) await Bun.sleep(50)
    const firstGuardrail = await page.evaluate(`[...document.querySelectorAll('.request--guardrail .request__actions button')].map(button => button.textContent.trim())`, decodeArray(decodeString))
    await page.evaluate(`[...document.querySelectorAll('.request--guardrail .request__actions button')].find(button => button.textContent.trim() === 'Allow once').click()`)
    for (let attempt = 0; attempt < 30 && !await page.evaluate(`document.querySelector('.request--guardrail .request__header')?.textContent?.includes('Guardrail · force-push · 1 of 4')`); attempt += 1) await Bun.sleep(50)
    const secondGuardrail = await page.evaluate(`[...document.querySelectorAll('.request--guardrail .request__actions button')].map(button => button.textContent.trim())`, decodeArray(decodeString))
    expect([firstGuardrail, secondGuardrail]).toEqual([["Deny", "Allow once", "Allow for this Session"], ["Deny", "Allow once", "Allow for this Session"]])
    await page.close()
  }, 30_000)

  test("sends each rendered guardrail decision once and removes its pending card", async () => {
    for (const [label, reply] of [["Deny", "reject"], ["Allow once", "once"], ["Allow for this Session", "always"]] as const) {
      const page = await scenario("permission-guardrail-form-requests", 768, "Guardrail · destructive-git · 1 of 2")
      try {
        expect(await page.evaluate(`[...document.querySelectorAll('.request--guardrail .request__actions button')].map(button => button.textContent.trim())`)).toEqual(["Deny", "Allow once", "Allow for this Session"])
        await page.evaluate(`[...document.querySelectorAll('.request--guardrail .request__actions button')].find(button => button.textContent.trim() === ${JSON.stringify(label)})?.click()`)
        for (let attempt = 0; attempt < 30; attempt += 1) {
          if (await page.evaluate(`document.querySelector('.request--guardrail') === null`)) break
          await Bun.sleep(50)
        }
        expect(await page.evaluate(`({
          requests: window.remoteMutationReport().filter(request => request.operation === 'session.guardrail.request.reply'),
          pending: document.querySelectorAll('.request--guardrail').length,
        })`)).toEqual({
          requests: [{ operation: "session.guardrail.request.reply", input: { requestID: "grq_force", reply } }],
          pending: 0,
        })
      } finally {
        await page.close()
      }
    }
  }, 30_000)

  test("supports keyboard and coarse-pointer operation for device, delivery, appearance, and overlays", async () => {
    const workspace = await scenario("conversation-workspace", 768, "Run test suite against auth services.")
    await goToDestination(workspace, "settings")
    await workspace.evaluate(`location.hash = '#settings/machine'`)
    for (let attempt = 0; attempt < 40 && !await workspace.evaluate(`(document.querySelectorAll('.preferences__more:not([open]) summary').forEach(node => node.click()), document.querySelector('[aria-labelledby="machine-settings"] .machine-row__edit') !== null)`); attempt += 1) await Bun.sleep(50)
    await workspace.evaluate(`document.querySelector('[aria-labelledby="machine-settings"] .machine-row__edit')?.focus()`)
    await workspace.pressKey("Enter", "Enter", 13, "\r")
    expect(await workspace.evaluate(`document.activeElement === document.querySelector('[aria-labelledby="machine-settings"] .machine-row__input') && document.activeElement !== null`)).toBe(true)
    await workspace.pressEscape()
    expect(await workspace.evaluate(`document.querySelector('[aria-labelledby="machine-settings"] .machine-row__input') === null && document.activeElement?.classList.contains('machine-row__edit') === true`)).toBe(true)

    await goToDestination(workspace, "chat")
    for (let attempt = 0; attempt < 40 && !await workspace.evaluate(`document.querySelector('.composer__delivery-toggle') !== null`); attempt += 1) await Bun.sleep(50)

    await workspace.evaluate(`document.querySelector('.composer__delivery-toggle')?.focus()`)
    expect(await workspace.evaluate(`document.activeElement?.getAttribute('aria-label') ?? null`)).toBe("Steer mode; switch to Queue")
    await workspace.pressKey(" ", "Space", 32)
    expect(await workspace.evaluate(`(() => { const toggle = document.querySelector('.composer__delivery-toggle'); return { pressed: toggle?.getAttribute('aria-pressed') ?? null, label: toggle?.getAttribute('aria-label') ?? null } })()`)).toEqual({ pressed: "true", label: "Queue mode; switch to Steer" })

    await workspace.close()

    const settings = await scenario("autonomy-goal-notification-settings", 390, "Appearance")
    await settings.setCoarsePointer(true)
    const coarse = await settings.evaluate(`(() => {
      const appearance=document.querySelector('#appearance-settings')?.closest('section');
      const controls=[...appearance.querySelectorAll('button')].filter(button=>button.getBoundingClientRect().width>0);
      return {
        minimum:Math.min(...controls.map(control=>control.getBoundingClientRect().height)),
        themes:appearance.querySelectorAll('[role="radio"]').length,
      };
    })()`, (value: unknown) => { const record = decodeRecord(value); return { ...record, minimum: (decodeNumber)(record["minimum"]), themes: (decodeNumber)(record["themes"]) } })
    expect(coarse.minimum).toBeGreaterThanOrEqual(44)
    expect(coarse.themes).toBe(3)
    await settings.close()
  }, 30_000)

  test("keeps Settings controls in product order and density", async () => {
    const mobile = await scenario("autonomy-goal-notification-settings", 390, "Appearance")
    for (let attempt = 0; attempt < 40 && !await mobile.evaluate(`document.querySelector('#appearance-settings') !== null`); attempt += 1) await Bun.sleep(50)
    const appearance = await mobile.evaluate(`(() => {
      const heading = document.querySelector('#appearance-settings');
      const category = heading?.closest('section')?.querySelector('.settings__category');
      return {
        categoryHidden: !(category instanceof HTMLElement) || getComputedStyle(category).display === 'none',
        themes: [...document.querySelectorAll('.appearance-segments [role="radio"]')].map(button => button.textContent.trim()).slice(0, 3),
        headingSize: parseFloat(getComputedStyle(heading).fontSize),
      };
    })()`, (value: unknown) => { const record = decodeRecord(value); return { categoryHidden: decodeBoolean(record["categoryHidden"]), themes: decodeArray(decodeString)(record["themes"]), headingSize: decodeNumber(record["headingSize"]) } })
    expect(appearance.categoryHidden).toBe(true)
    expect(appearance.themes).toEqual(["Dark", "Light", "System"])
    expect(appearance.headingSize).toBe(18)
    await mobile.evaluate(`location.hash = '#settings/notice'`)
    await Bun.sleep(300)
    await mobile.evaluate(`document.querySelector('.preferences__more summary')?.click()`)
    for (let attempt = 0; attempt < 40 && !await mobile.evaluate(`document.querySelector('#notification-settings') !== null && document.body.innerText.includes('Machine offline')`); attempt += 1) await Bun.sleep(50)
    const notifications = await mobile.evaluate(`(() => {
      const heading = document.querySelector('#notification-settings');
      const category = heading?.closest('section')?.querySelector('.settings__category');
      return {
        categoryHidden: !(category instanceof HTMLElement) || getComputedStyle(category).display === 'none',
        headingSize: parseFloat(getComputedStyle(heading).fontSize),
      };
    })()`, (value: unknown) => { const record = decodeRecord(value); return { categoryHidden: decodeBoolean(record["categoryHidden"]), headingSize: decodeNumber(record["headingSize"]) } })
    expect(notifications.categoryHidden).toBe(true)
    expect(notifications.headingSize).toBe(18)
    await mobile.close()
  }, 30_000)
})

async function goToDestination(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>, destination: string) {
  const link = `dialog.overlay--sessions-sheet[open] .destinations a[data-destination="${destination}"]`
  await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
  for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector(${JSON.stringify(link)}) !== null`); attempt += 1) await Bun.sleep(50)
  await page.evaluate(`document.querySelector(${JSON.stringify(link)}).click()`)
}

async function scenario(scenarioName: string, width: number, expected: string, theme?: "dark" | "light") {
  return fixture(`scenario=${scenarioName}-${width}`, width, expected, theme)
}

async function selectSessionWorkspace(page: Awaited<ReturnType<NonNullable<typeof browser>["openPage"]>>, directory: string, expected: string, scope = ".app", row = ".sessions-table__row") {
  if (scope === ".overlay--sessions-sheet") {
    await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[data-destination="sessions"]') !== null`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open] .destinations a[data-destination="sessions"]').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.sessions-page__workspace-select [aria-label=Workspace]') !== null`); attempt += 1) await Bun.sleep(50)
    await selectSessionWorkspace(page, directory, expected)
    await page.evaluate(`[...document.querySelectorAll('.sessions-table__select')].find(button => button.textContent.includes(${JSON.stringify(expected)}))?.click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('.top-bar__title')?.textContent?.includes(${JSON.stringify(expected)}) ?? false`); attempt += 1) await Bun.sleep(50)
    await page.evaluate(`document.querySelector('.top-bar:not([inert]) .top-bar__switcher').click()`)
    for (let attempt = 0; attempt < 40 && !await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open] .session-row')?.textContent?.includes(${JSON.stringify(expected)}) ?? false`); attempt += 1) await Bun.sleep(50)
    expect(await page.evaluate(`[...document.querySelectorAll('dialog.overlay--sessions-sheet[open] .session-list__group')].map(group => group.textContent.trim()).some(heading => heading === ${JSON.stringify(directory)} || heading.endsWith(${JSON.stringify(`/${directory}`)}))`)).toBe(true)
    expect(await page.evaluate(`document.querySelector('dialog.overlay--sessions-sheet[open] .workspace-select') === null`)).toBe(true)
    return
  }
  await page.evaluate(`(async () => {
    const root = document.querySelector(${JSON.stringify(scope)});
    const name = ${JSON.stringify(directory)};
    const visible = (element) => element instanceof HTMLElement && element.getBoundingClientRect().width > 0;
    const trigger = [...root.querySelectorAll('.workspace-select [aria-label="Workspace"]')].find(visible);
    if (!trigger) throw new Error('Workspace control missing');
    trigger.click();
    for (let attempt = 0; attempt < 40 && document.querySelectorAll('.custom-select__option').length === 0; attempt += 1) await new Promise((resolve) => setTimeout(resolve, 25));
    const option = [...document.querySelectorAll('.custom-select__option')].find((entry) => entry.textContent.replace(/^\\s*✓/, '').trim().startsWith(name));
    if (!option) throw new Error('Workspace option missing');
    option.click();
    document.querySelector('.custom-select__confirm')?.click();
  })()`)
  for (let attempt = 0; attempt < 40; attempt += 1) {
    if (await page.evaluate(`document.querySelector(${JSON.stringify(`${scope} ${row}`)})?.textContent?.includes(${JSON.stringify(expected)}) ?? false`)) return
    await Bun.sleep(50)
  }
  throw new Error(`Session workspace ${directory} did not settle`)
}

async function fixture(query: string, width: number, expected: string, theme?: "dark" | "light", height = 1600) {
  const page = await requireBrowser().openPage()
  await page.setViewport(width, height)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  for (let attempt = 0; attempt < 50; attempt += 1) {
    await page.evaluate(`document.querySelectorAll('.preferences__more:not([open]) summary').forEach(node => node.click())`)
    if (await page.evaluate(`(document.body.innerText.includes(${JSON.stringify(expected)}) || document.querySelector('.remote-connection')?.getAttribute('aria-label')?.includes(${JSON.stringify(expected)}))`)) {
      if (theme !== undefined) {
        await page.evaluate(`document.documentElement.dataset.theme = ${JSON.stringify(theme)}`)
      }
      return page
    }
    await Bun.sleep(100)
  }
  await page.close()
  throw new Error(`${query} at ${width}px did not settle`)
}

function requireBrowser() {
  if (!browser) throw new Error("Browser was not initialized")
  return browser
}

function url(path: string): string {
  return `http://127.0.0.1:${port}${path}`
}

async function ready(): Promise<boolean> {
  try {
    return (await fetch(url("/verify/remote.html"))).ok
  } catch {
    return false
  }
}
