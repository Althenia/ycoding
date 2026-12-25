import { OPEN_SESSIONS_MORE } from "./workspace-controls"
import { afterAll, beforeAll, describe, expect, test } from "bun:test"
import { launchBrowser, decodeArray, decodeBoolean, decodeNumber, decodeRecord, decodeString } from "./cdp"

const port = 4851
const browserPath = process.env.YCODING_WEB_CHROME
if (!browserPath) throw new Error("Set YCODING_WEB_CHROME to an installed Chromium or Chrome executable.")
let server: ReturnType<typeof Bun.spawn> | undefined
let browser: Awaited<ReturnType<typeof launchBrowser>> | undefined
type Page = Awaited<ReturnType<Awaited<ReturnType<typeof launchBrowser>>["openPage"]>>
const themes = ["dark", "light"] as const

beforeAll(async () => {
  server = Bun.spawn(["bunx", "vite", "--host", "127.0.0.1", "--port", `${port}`, "--strictPort"], { cwd: new URL("..", import.meta.url).pathname, env: { ...process.env, YCODING_WEB_VERIFY: "1" }, stdout: "ignore", stderr: "ignore" })
  for (let attempt = 0; attempt < 100; attempt++) {
    if (await fetch(`http://127.0.0.1:${port}/verify/remote.html`).then((result) => result.ok, () => false)) { browser = await launchBrowser(browserPath, 1440, 900); return }
    await Bun.sleep(100)
  }
  throw new Error("Remote fixture did not start")
}, 60_000)
afterAll(async () => { await browser?.close(); server?.kill(); if (server) await server.exited }, 30_000)

async function until(page: Page, expression: string) {
  for (let attempt = 0; attempt < 400; attempt++) { if (await page.evaluate(expression)) return; await Bun.sleep(40) }
  throw new Error(`Did not settle: ${expression}`)
}

async function open(query: string, width: number, height: number, theme: (typeof themes)[number], ready: string) {
  const page = await browser!.openPage()
  await page.setViewport(width, height)
  if (width <= 768) await page.setCoarsePointer(true)
  await page.navigate(`http://127.0.0.1:${port}/verify/remote.html?${query}`)
  await until(page, `(document.body.innerText.includes(${JSON.stringify(ready)}) || document.querySelector('.remote-connection')?.getAttribute('aria-label')?.includes(${JSON.stringify(ready)}))`)
  await page.evaluate(`document.documentElement.dataset.theme=${JSON.stringify(theme)}`)
  await page.evaluate(`document.querySelector('.fixture__banner')?.remove();document.querySelector('.fixture__controls')?.remove();document.fonts.ready`)
  await Bun.sleep(250)
  return page
}

const projectScenario = (width: number) => `scenario=coordination-projects-${width < 768 ? 390 : 1440}`
const press = (page: Page, name: string) => page.evaluate(`[...document.querySelectorAll('button,a')].filter(e=>e.getClientRects().length&&!e.closest('[inert]')).find(e=>(e.getAttribute('aria-label')||e.textContent).trim()===${JSON.stringify(name)}).click()`)
async function openDisclosure(page: Page, prefix: "Workspace" | "Master session") {
  await until(page, `[...document.querySelectorAll('form.project-create details > summary')].some(el => el.getClientRects().length > 0 && el.textContent.trim().startsWith(${JSON.stringify(prefix)}))`)
  await page.evaluate(`(() => {
    const summary = [...document.querySelectorAll('form.project-create details > summary')].find(el => el.getClientRects().length > 0 && el.textContent.trim().startsWith(${JSON.stringify(prefix)}))
    const details = summary.closest('details')
    if (!details.open) summary.click()
  })()`)
  await until(page, `[...document.querySelectorAll('form.project-create details > summary')].find(el => el.textContent.trim().startsWith(${JSON.stringify(prefix)}))?.closest('details')?.open === true`)
}
async function newProject(width: number, height: number, theme: (typeof themes)[number]) {
  const page = await open(projectScenario(width), width, height, theme, "Release train")
  await press(page, "New project")
  await until(page, `!!document.querySelector('.project-create')`)
  await Bun.sleep(300)
  return page
}

describe("New project form", () => {
  test("aligns the 580px single form to the start with collapsed Workspace and Master session disclosures, Outcome textarea, and visible actions", async () => {
    for (const theme of themes) for (const [width, height] of [[1440, 900], [2560, 1440]] as const) {
      const page = await newProject(width, height, theme)
      try {
        const state = await page.evaluate(`(() => {
          const formEl = document.querySelector('form.project-create')
          const projectsEl = formEl?.closest('.projects')
          const innerEl = projectsEl?.closest('.preferences__inner')
          const form = formEl.getBoundingClientRect()
          const projects = projectsEl.getBoundingClientRect()
          const inner = innerEl.getBoundingClientRect()
          const projectsStyle = getComputedStyle(projectsEl)
          const contentStart = projects.left + parseFloat(projectsStyle.paddingLeft) + parseFloat(projectsStyle.borderLeftWidth)
          const contentEnd = projects.right - parseFloat(projectsStyle.paddingRight) - parseFloat(projectsStyle.borderRightWidth)
          const contentWidth = contentEnd - contentStart
          const disclosures = [...formEl.querySelectorAll('details > summary')].map((summary) => {
            const rect = summary.getBoundingClientRect()
            return {
              text: summary.textContent.trim(),
              open: summary.closest('details').open,
              visible: rect.width > 0 && rect.height > 0,
            }
          })
          const outcome = formEl.querySelector('textarea.project-create__outcome')
          const outcomeRect = outcome?.getBoundingClientRect()
          const actions = [...formEl.querySelectorAll('.project-create__actions button')].map((btn) => {
            const rect = btn.getBoundingClientRect()
            return {
              label: btn.textContent.trim(),
              inViewport: rect.width > 0 && rect.height > 0 && rect.left >= 0 && rect.top >= 0 && rect.right <= innerWidth + 1 && rect.bottom <= innerHeight + 1,
              insideForm: rect.left >= form.left - 1 && rect.right <= form.right + 1,
            }
          })
          return {
            hasInner: Boolean(innerEl),
            width: form.width,
            contentWidth,
            start: form.left - contentStart,
            end: contentEnd - form.right,
            clipped: form.left < inner.left - 1 || form.right > inner.right + 1 || form.right > contentEnd + 1 || form.left < 0 || form.right > innerWidth + 1 || formEl.scrollWidth > formEl.clientWidth + 1 || projectsEl.scrollWidth > projectsEl.clientWidth + 1 || innerEl.scrollWidth > innerEl.clientWidth + 1,
            steps: formEl.querySelectorAll('.project-step').length,
            disclosures,
            outcomeVisible: Boolean(outcomeRect && outcomeRect.width > 0 && outcomeRect.height > 0 && outcomeRect.left >= form.left - 1 && outcomeRect.right <= form.right + 1 && outcomeRect.top >= 0 && outcomeRect.bottom <= innerHeight + 1),
            actions,
            overflow: document.documentElement.scrollWidth > innerWidth,
          }
        })()`, decodeRecord)
        const detail = JSON.stringify({ theme, width, state })
        expect(decodeBoolean(state["hasInner"]), detail).toBe(true)
        expect(Math.abs(decodeNumber(state["width"]) - Math.min(decodeNumber(state["contentWidth"]), 580)), detail).toBeLessThanOrEqual(2)
        expect(Math.abs(decodeNumber(state["start"])), detail).toBeLessThanOrEqual(2)
        expect(decodeNumber(state["end"]), detail).toBeGreaterThan(Math.abs(decodeNumber(state["start"])))
        expect(decodeBoolean(state["clipped"]), detail).toBe(false)
        expect(decodeNumber(state["steps"]), detail).toBe(0)
        const disclosures = decodeArray(decodeRecord)(state["disclosures"])
        expect(disclosures.length, detail).toBe(2)
        expect(decodeString(disclosures[0]!["text"]).startsWith("Workspace"), detail).toBe(true)
        expect(decodeBoolean(disclosures[0]!["open"]), detail).toBe(false)
        expect(decodeBoolean(disclosures[0]!["visible"]), detail).toBe(true)
        expect(decodeString(disclosures[1]!["text"]).startsWith("Master session"), detail).toBe(true)
        expect(decodeBoolean(disclosures[1]!["open"]), detail).toBe(false)
        expect(decodeBoolean(disclosures[1]!["visible"]), detail).toBe(true)
        expect(decodeBoolean(state["outcomeVisible"]), detail).toBe(true)
        const actions = decodeArray(decodeRecord)(state["actions"])
        expect(actions.map((item) => [decodeString(item["label"]), decodeBoolean(item["inViewport"]), decodeBoolean(item["insideForm"])]), detail).toEqual([
          ["Create project", true, true],
          ["Cancel", true, true],
        ])
        expect(decodeBoolean(state["overflow"]), detail).toBe(false)
      } finally { await page.close() }
    }
  }, 60_000)

  test("expands Workspace and Master session disclosures cleanly inside the single-column form across desktop and phone", async () => {
    for (const theme of themes) for (const width of [1440, 390] as const) {
      const page = await newProject(width, 900, theme)
      try {
        const before = await page.evaluate(`(() => ({
          steps: document.querySelectorAll('.project-create .project-step').length,
          openCount: [...document.querySelectorAll('form.project-create details')].filter(d => d.open).length,
          overflow: document.documentElement.scrollWidth > innerWidth,
        }))()`, decodeRecord)
        expect(decodeNumber(before["steps"]), JSON.stringify({ theme, width, before })).toBe(0)
        expect(decodeNumber(before["openCount"]), JSON.stringify({ theme, width, before })).toBe(0)
        expect(decodeBoolean(before["overflow"]), JSON.stringify({ theme, width, before })).toBe(false)

        await openDisclosure(page, "Master session")
        await until(page, `!!document.querySelector('.project-segmented .filters__option')`)
        await press(page, "Create a new Session")
        await openDisclosure(page, "Workspace")
        await until(page, `!!document.querySelector('#project-directory-path')`)

        const after = await page.evaluate(`(() => {
          const form = document.querySelector('form.project-create').getBoundingClientRect()
          const dir = document.querySelector('#project-directory-path').getBoundingClientRect()
          const seg = document.querySelector('.project-segmented').getBoundingClientRect()
          return {
            dirInside: dir.left >= form.left - 1 && dir.right <= form.right + 1,
            segInside: seg.left >= form.left - 1 && seg.right <= form.right + 1,
            overflow: document.documentElement.scrollWidth > innerWidth,
          }
        })()`, decodeRecord)
        expect(decodeBoolean(after["dirInside"]), JSON.stringify({ theme, width, after })).toBe(true)
        expect(decodeBoolean(after["segInside"]), JSON.stringify({ theme, width, after })).toBe(true)
        expect(decodeBoolean(after["overflow"]), JSON.stringify({ theme, width, after })).toBe(false)
      } finally { await page.close() }
    }
  }, 60_000)

  test("shows a selected fill on the Master source and an accent outline on the selected Settings theme", async () => {
    for (const theme of themes) {
      const project = await newProject(1440, 900, theme)
      try {
        await openDisclosure(project, "Master session")
        const fills = await project.evaluate(`(() => {
          const options = [...document.querySelectorAll('.project-segmented .filters__option')].map(option => getComputedStyle(option).backgroundColor);
          const probe = document.createElement('span'); probe.style.backgroundColor = 'var(--yc-accent-tonal)'; document.body.append(probe); const tonal = getComputedStyle(probe).backgroundColor; probe.remove();
          return { active: options[0], inactive: options[1], tonal };
        })()`, decodeRecord)
        expect(fills["active"], JSON.stringify({ theme, fills })).toBe(fills["tonal"])
        expect(fills["inactive"], JSON.stringify({ theme, fills })).not.toBe(fills["tonal"])
      } finally { await project.close() }
      const settings = await open("view=settings", 1440, 900, theme, "Appearance")
      try {
        await until(settings, `document.querySelectorAll('.preferences__theme').length === 3`)
        const cards = await settings.evaluate(`(() => {
          const probe = document.createElement('span');
          probe.style.color = 'var(--yc-accent-ink)';
          document.querySelector('.preferences__themes').append(probe);
          const accent = getComputedStyle(probe).color;
          probe.remove();
          return [...document.querySelectorAll('.preferences__theme')].map(button => {
            const picture = getComputedStyle(button.querySelector('.preferences__theme-pic'));
            return [button.getAttribute('aria-checked'), picture.outlineWidth, picture.outlineColor === accent];
          }).sort();
        })()`)
        expect(cards, theme).toEqual([["false", "2px", false], ["false", "2px", false], ["true", "2px", true]])
      } finally { await settings.close() }
    }
  }, 60_000)

  test("styles the empty Session search note with the owned note class", async () => {
    for (const theme of themes) {
      const page = await newProject(1440, 900, theme)
      try {
        await openDisclosure(page, "Master session")
        await page.evaluate(`(() => { const field = document.querySelector('.project-picker input[type=search]'); field.value = 'zzzz-no-match'; field.dispatchEvent(new InputEvent('input', { bubbles: true })) })()`)
        await until(page, `document.body.innerText.includes('Nothing matches that filter.')`)
        const note = await page.evaluate(`(() => {
          const note = [...document.querySelectorAll('.project-picker [role=status]')].find(node => node.textContent.trim() === 'Nothing matches that filter.'), style = getComputedStyle(note);
          const probe = document.createElement('span'); probe.style.color = 'var(--yc-ink-secondary)'; document.body.append(probe); const secondary = getComputedStyle(probe).color; probe.remove();
          return { owned: note.classList.contains('project-empty-note'), size: style.fontSize, color: style.color, secondary };
        })()`, decodeRecord)
        expect(decodeBoolean(note["owned"]), JSON.stringify({ theme, note })).toBe(true)
        expect(decodeString(note["size"]), JSON.stringify({ theme, note })).toBe("14px")
        expect(note["color"], JSON.stringify({ theme, note })).toBe(note["secondary"])
      } finally { await page.close() }
    }
  }, 60_000)
})

describe("Sessions page", () => {
  test("keeps one primary New chat and a secondary workspace action", async () => {
    for (const theme of themes) for (const [width, height] of [[1440, 900], [390, 844]] as const) {
      const page = await open("view=sessions", width, height, theme, "Stream remote output safely")
      try {
        const actions = await page.evaluate(`[...document.querySelectorAll('.sessions-page .new-session__trigger')].filter(node => node.getClientRects().length).map(node => ({ name: node.getAttribute('aria-label'), primary: node.classList.contains('button--primary'), secondary: node.classList.contains('button--secondary') }))`, decodeArray(decodeRecord))
        const detail = JSON.stringify({ theme, width, actions })
        expect(actions.filter((action) => action["primary"] === true).map((action) => action["name"]), detail).toEqual(["New chat"])
        const workspace = actions.find((action) => String(action["name"]).startsWith("New chat in "))
        expect(workspace?.["secondary"], detail).toBe(true)
      } finally { await page.close() }
    }
  }, 60_000)

  test("puts the Workspace select and search in one row from 1024px and stacks them below", async () => {
    for (const theme of themes) for (const [width, height] of [[2560, 1440], [1440, 900], [768, 1024], [390, 844]] as const) {
      const page = await open("view=sessions", width, height, theme, "Stream remote output safely")
      try {
        await page.evaluate(`document.querySelector('.sessions-page__find > .sessions-page__more:not([open]) > summary')?.click()`)
        await until(page, `document.querySelector('.sessions-page__find > .sessions-page__more').open`)
        await page.evaluate(OPEN_SESSIONS_MORE)
        const state = await page.evaluate(`(() => {
          const rect = selector => document.querySelector(selector).getBoundingClientRect();
          const select = rect('.sessions-page__workspace-select'), search = rect('.sessions-page__content input[type="search"]'), content = rect('.sessions-page__content');
          return { selectTop: select.top, selectBottom: select.bottom, selectStart: select.left, selectEnd: select.right, searchTop: search.top, searchBottom: search.bottom, searchStart: search.left, searchEnd: search.right, contentStart: content.left, contentEnd: content.right };
        })()`, decodeRecord)
        const n = (key: string) => decodeNumber(state[key])
        const detail = JSON.stringify({ theme, width, state })
        if (width >= 1024) {
          expect(Math.abs(n("selectBottom") - n("searchBottom")), detail).toBeLessThanOrEqual(1)
          expect(n("selectEnd"), detail).toBeLessThanOrEqual(n("searchStart"))
          expect(Math.abs(n("selectStart") - n("contentStart")), detail).toBeLessThanOrEqual(1)
          expect(Math.abs(n("searchEnd") - n("contentEnd")), detail).toBeLessThanOrEqual(1)
          expect(n("selectEnd") - n("selectStart"), detail).toBeLessThanOrEqual(400)
        } else {
          expect(n("searchTop"), detail).toBeGreaterThanOrEqual(n("selectBottom"))
          expect(Math.abs(n("selectEnd") - n("contentEnd")), detail).toBeLessThanOrEqual(1)
          expect(Math.abs(n("searchEnd") - n("contentEnd")), detail).toBeLessThanOrEqual(1)
        }
      } finally { await page.close() }
    }
  }, 90_000)

  test("keeps the Sessions library unified filter bar and action controls free of overflow with 44px targets", async () => {
    for (const theme of themes) {
      for (const [width, height] of [[1440, 900], [768, 1024], [390, 844]] as const) {
        const page = await open("view=sessions&inventoryCount=120", width, height, theme, "Sessions")
        try {
          await until(page, `document.querySelectorAll('.sessions-table__row').length > 0`)
          const state = await page.evaluate(`(() => {
            const scroller = document.querySelector('.workspace__scroll');
            const controls = [...document.querySelectorAll('.sessions-table__row:first-of-type .sessions-table__actions button')].map(button => { const box = button.getBoundingClientRect(); return { width: box.width, height: box.height, end: box.right, name: button.getAttribute('aria-label') } });
            const row = document.querySelector('.sessions-table__row').getBoundingClientRect();
            return { scrollOverflow: scroller.scrollWidth - scroller.clientWidth, pageOverflow: document.documentElement.scrollWidth - innerWidth, controls, rowEnd: row.right, carousels: document.querySelectorAll('.running-sessions').length, filterGroups: document.querySelectorAll('.sessions-page .session-filters').length };
          })()`, decodeRecord)
          const detail = JSON.stringify({ theme, width, state })
          expect(decodeNumber(state["scrollOverflow"]), detail).toBeLessThanOrEqual(0)
          expect(decodeNumber(state["pageOverflow"]), detail).toBeLessThanOrEqual(0)
          expect(decodeNumber(state["carousels"]), detail).toBe(0)
          expect(decodeNumber(state["filterGroups"]), detail).toBe(1)
          const controls = decodeArray(decodeRecord)(state["controls"])
          expect(controls.length, detail).toBeGreaterThanOrEqual(2)
          for (const control of controls) {
            expect(decodeNumber(control["width"]), detail).toBeGreaterThanOrEqual(44)
            expect(decodeNumber(control["height"]), detail).toBeGreaterThanOrEqual(44)
            expect(decodeNumber(control["end"]), detail).toBeLessThanOrEqual(decodeNumber(state["rowEnd"]) + 1)
          }
        } finally { await page.close() }
      }
    }
  }, 120_000)

  test("aligns one actions cell per row and keeps titles to one line", async () => {
    for (const theme of themes) for (const [width, height] of [[2560, 1440], [1440, 900], [768, 1024], [390, 844]] as const) for (const [scenario, ready, rowCount] of [["session-list-waiting-1440", "Waiting review", 3], ["session-list-1440", "Async Auth Token Revocation Migration", 1]] as const) {
      const page = await open(`scenario=${scenario}`, width, height, theme, ready)
      try {
        const state = await page.evaluate(`(() => {
          const rows = [...document.querySelectorAll('.sessions-table__row')].filter(row => row.getClientRects().length);
          return rows.map(row => { const box = row.getBoundingClientRect(), pin = row.querySelector('.sessions-table__actions button').getBoundingClientRect(), actions = row.querySelector('.sessions-table__actions').getBoundingClientRect(), status = row.querySelector('.sessions-table__status').getBoundingClientRect(), name = row.querySelector('.sessions-table__name'), line = parseFloat(getComputedStyle(name).lineHeight);
            return { pinEnd: actions.right, rowEnd: box.right, pinStart: pin.left, statusEnd: status.right, nameHeight: name.getBoundingClientRect().height, line, pinWidth: pin.width, pinHeight: pin.height } });
        })()`, decodeArray(decodeRecord))
        expect(state.length, `${scenario} ${theme} ${width}`).toBe(rowCount)
        const ends = new Set(state.map((row) => Math.round(decodeNumber(row["pinEnd"]))))
        const detail = JSON.stringify({ theme, width, state: state.slice(0, 3) })
        expect(ends.size, detail).toBe(1)
        for (const row of state) {
          expect(decodeNumber(row["pinWidth"]), detail).toBeGreaterThanOrEqual(44)
          expect(decodeNumber(row["pinHeight"]), detail).toBeGreaterThanOrEqual(44)
          expect(decodeNumber(row["nameHeight"]), detail).toBeLessThanOrEqual(decodeNumber(row["line"]) * 1.2)
        }
      } finally { await page.close() }
    }
  }, 120_000)
})

describe("Settings and offline states", () => {
  test("shows Settings sections as hairline-divided open groups on the page plane", async () => {
    for (const theme of themes) for (const [width, height] of [[2560, 1440], [1440, 900], [768, 1024], [390, 844]] as const) {
      const page = await open("view=settings", width, height, theme, "Appearance")
      try {
        const collected: Record<string, unknown>[] = []
        for (const [slug, selector] of [
          ["appearance", "#appearance-settings"],
          ["notice", "#notification-settings"],
          ["machine", "#machine-settings"],
          ["account", "#account-settings"],
        ] as const) {
          await page.evaluate(`location.hash = ${JSON.stringify(`#settings/${slug}`)}`)
          await until(page, `(() => { document.querySelectorAll('.settings .preferences__more:not([open]) > summary').forEach(summary => summary.click()); return document.querySelector(${JSON.stringify(selector)}) !== null })()`)
          await until(page, `document.querySelector(${JSON.stringify(selector)}) !== null`)
          const sections = await page.evaluate(`[...document.querySelectorAll('.settings .settings__section')].filter(section => section.getClientRects().length).map(section => { const style = getComputedStyle(section); const inner = section.firstElementChild.getBoundingClientRect(), box = section.getBoundingClientRect(); return { border: style.borderTopWidth, radius: style.borderTopLeftRadius, background: style.backgroundColor, inset: inner.left - box.left } })`, decodeArray(decodeRecord))
          collected.push(...sections)
        }
        expect(collected.length).toBeGreaterThan(3)
        for (const section of collected) {
          const detail = JSON.stringify({ theme, width, section })
          expect(["0px", "1px"], detail).toContain(decodeString(section["border"]))
          expect(section["radius"], detail).toBe("0px")
          expect(section["background"], detail).toBe("rgba(0, 0, 0, 0)")
          expect(decodeNumber(section["inset"]), detail).toBe(0)
        }
      } finally { await page.close() }
    }
  }, 120_000)

  test("reports an unreachable machine in the connection status without a banner", async () => {
    for (const theme of themes) for (const [width, height] of [[1440, 900], [768, 1024], [390, 844]] as const) {
      const page = await open("scenario=selected-machine-offline-768", width, height, theme, "Studio Mac is not reachable")
      try {
        const state = await page.evaluate(`(() => { const connection=document.querySelector('.remote-connection'), box=connection.getBoundingClientRect(), header=document.querySelector('.app-header').getBoundingClientRect(); return { label:connection.getAttribute('aria-label'), visible:box.width>0 && box.height>0, inside:box.left>=header.left && box.right<=header.right && box.top>=header.top && box.bottom<=header.bottom, banner:!!document.querySelector('.notice-strip') } })()`, decodeRecord)
        expect(state["label"]).toContain("Studio Mac is not reachable")
        expect(state["label"]).toContain("Reconnect after it is back online.")
        expect(state["visible"]).toBe(true)
        expect(state["inside"]).toBe(true)
        expect(state["banner"]).toBe(false)
      } finally { await page.close() }
    }
  }, 120_000)
})

describe("Touch targets", () => {
  test("keeps the Sessions sheet status filters open and padded at 44px on coarse pointers", async () => {
    for (const theme of themes) for (const [width, height] of [[768, 1024], [390, 844]] as const) {
      const page = await open("view=chat", width, height, theme, "Stream remote output safely")
      try {
        await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
        await Bun.sleep(300)
        const chips = await page.evaluate(`[...document.querySelectorAll('.session-panel .session-filters__option')].filter(chip => chip.getClientRects().length).map(chip => { const box = chip.getBoundingClientRect(); return { width: box.width, height: box.height, radius: getComputedStyle(chip).borderRadius } })`, decodeArray(decodeRecord))
        expect(chips.length).toBeGreaterThan(0)
        for (const chip of chips) {
          const detail = JSON.stringify({ theme, width, chips })
          expect(chip["radius"], detail).toBe("0px")
          expect(decodeNumber(chip["height"]), detail).toBeGreaterThanOrEqual(44)
          expect(decodeNumber(chip["width"]), detail).toBeGreaterThanOrEqual(44)
          expect(decodeNumber(chip["width"]), detail).toBeGreaterThan(decodeNumber(chip["height"]) + 2)
        }
      } finally { await page.close() }
    }
  }, 120_000)

  test("leaves no per-day or total control under 44px on the Usage page for coarse pointers and keeps them for fine pointers", async () => {
    for (const theme of themes) for (const [width, height, coarse] of [[390, 844, true], [768, 1024, true], [1440, 900, false]] as const) {
      const page = await open("scenario=usage-quotas-1440", width, height, theme, "Provider limits")
      try {
        await until(page, `document.querySelectorAll('.usage-chart__bar').length === 30 && document.querySelector('.usage-donut__total') !== null`)
        const state = await page.evaluate(`({ coarse: matchMedia('(pointer: coarse)').matches, small: [...document.querySelectorAll('.usage-chart [tabindex], .usage-donut__total[tabindex]')].filter(element => Math.min(element.getBoundingClientRect().width, element.getBoundingClientRect().height) < 44).length, focusable: document.querySelectorAll('.usage-chart__bar[tabindex="0"], .usage-donut__total[tabindex="0"]').length })`, decodeRecord)
        const detail = JSON.stringify({ theme, width, state })
        expect(state["coarse"], detail).toBe(coarse)
        if (coarse) { expect(state["small"], detail).toBe(0); expect(state["focusable"], detail).toBe(0) }
        else expect(state["focusable"], detail).toBe(31)
        if (coarse) {
          await page.evaluate(`(() => { document.querySelector('.usage-chart > svg').scrollIntoView({ block: 'center' }); const box = document.querySelector('.usage-chart > svg').getBoundingClientRect(); const target = document.elementFromPoint(box.left + box.width * 0.5, box.top + box.height * 0.5); target.dispatchEvent(new MouseEvent('click', { bubbles: true, clientX: box.left + box.width * 0.5, clientY: box.top + box.height * 0.5 })) })()`)
          await until(page, `document.querySelector('.usage-chart__tooltip') !== null`)
          expect(await page.evaluate(`/^\\d{4}-\\d{2}-\\d{2}/.test(document.querySelector('.usage-chart__tooltip strong').textContent.trim())`), detail).toBe(true)
        }
      } finally { await page.close() }
    }
  }, 120_000)
})

describe("Conversation Sessions sheet and header fit", () => {
  const openSessionsSheet = async (width: number, height: number, theme: (typeof themes)[number]) => {
    const page = await open("view=chat", width, height, theme, "Stream remote output safely")
    await until(page, `document.querySelector('.top-bar__switcher') !== null`)
    await page.evaluate(`document.querySelector('.top-bar__switcher').click()`)
    await until(page, `!!document.querySelector('.overlay--sessions-sheet .session-list__group')`)
    await Bun.sleep(300)
    return page
  }

  test("wraps Sessions sheet group headings at word boundaries instead of clipping them", async () => {
    for (const theme of themes) for (const [width, height] of [[1440, 900], [768, 1024], [390, 844]] as const) {
      const page = await openSessionsSheet(width, height, theme)
      try {
        const groups = await page.evaluate(`[...document.querySelectorAll('.session-list__group')].filter(group => group.getClientRects().length).map(group => ({ text: group.textContent.trim(), clipped: group.scrollWidth > group.clientWidth + 1 || group.scrollHeight > group.clientHeight + 1 }))`, decodeArray(decodeRecord))
        expect(groups.length).toBeGreaterThan(0)
        expect(groups.filter((group) => group["clipped"] === true), JSON.stringify({ theme, width })).toEqual([])
      } finally { await page.close() }
    }
  }, 120_000)

  test("keeps every Sessions sheet status filter inside the sheet", async () => {
    for (const theme of themes) for (const [width, height] of [[1440, 900], [768, 1024], [390, 844]] as const) {
      const page = await openSessionsSheet(width, height, theme)
      try {
        const state = await page.evaluate(`(() => { const filters = [...document.querySelectorAll('.session-filters')].find(node => node.getClientRects().length); const edge = filters.parentElement.getBoundingClientRect().right; return { options: [...filters.querySelectorAll('.session-filters__option')].map(option => ({ name: option.textContent.trim(), end: option.getBoundingClientRect().right })), edge } })()`, decodeRecord)
        const detail = JSON.stringify({ theme, width, state })
        for (const option of decodeArray(decodeRecord)(state["options"])) expect(decodeNumber(option["end"]), detail).toBeLessThanOrEqual(decodeNumber(state["edge"]) + 1)
      } finally { await page.close() }
    }
  }, 120_000)

  test("keeps the whole conversation title in the header text and accessible name, truncating only visually", async () => {
    for (const theme of themes) for (const [width, height] of [[2560, 1440], [1440, 900], [768, 1024], [390, 844]] as const) {
      const page = await open("view=chat", width, height, theme, "Stream remote output safely")
      try {
        const state = await page.evaluate(`(() => { const title = [...document.querySelectorAll('.top-bar__title')].find(node => node.getClientRects().length), switcher = title.closest('.top-bar__switcher'); return { text: title.textContent.trim(), label: switcher.getAttribute('aria-label'), ellipsis: getComputedStyle(title).textOverflow === 'ellipsis', nowrap: getComputedStyle(title).whiteSpace === 'nowrap', tall: title.scrollHeight > title.clientHeight + 1, hiddenTitle: title.clientWidth === 1 && title.clientHeight === 1 && getComputedStyle(title).clipPath === 'inset(50%)'  } })()`, decodeRecord)
        const detail = JSON.stringify({ theme, width, state })
        expect(state["text"], detail).toBe("Stream remote output safely")
        expect(decodeString(state["label"]), detail).toContain("Stream remote output safely")
        expect(decodeBoolean(state["ellipsis"]), detail).toBe(true)
        expect(decodeBoolean(state["nowrap"]), detail).toBe(true)
        expect(decodeBoolean(state["hiddenTitle"]), detail).toBe(width === 390)
        if (width !== 390) expect(decodeBoolean(state["tall"]), detail).toBe(false)
      } finally { await page.close() }
    }
  }, 120_000)

  test("shows the agent label in full in the status footer", async () => {
    for (const theme of themes) {
      const page = await open("view=chat", 768, 1024, theme, "Stream remote output safely")
      try {
        await page.evaluate(`[...document.querySelectorAll('.composer-toolbar__more')].find(node => node.getClientRects().length)?.click()`)
        await Bun.sleep(400)
        expect(await page.evaluate(`[...document.querySelectorAll('.composer-toolbar .mini-picker__trigger span')].some(label => label.getClientRects().length)`)).toBe(true)
        const clipped = await page.evaluate(`[...document.querySelectorAll('.composer-toolbar .mini-picker__trigger span')].filter(label => label.getClientRects().length && label.scrollWidth > label.clientWidth + 1).map(label => label.textContent.trim())`, decodeArray(decodeString))
        expect(clipped, JSON.stringify({ theme })).toEqual([])
      } finally { await page.close() }
    }
  }, 60_000)
})
